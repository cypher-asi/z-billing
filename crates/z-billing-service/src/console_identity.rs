//! Offline holder-identity verifier for zero sign in access tokens (test-only).
//!
//! Modeled on zauth at
//! [`74fc51d`](https://github.com/cypher-asi/zauth/tree/74fc51d4057b1d4560aea3e5c69bd7084ad83bfe):
//! `crates/zid-sessions/src/service/tokens.rs` (`verify_jwt_internal`,
//! `build_token_claims`) and `crates/zid-sessions/src/types.rs` (`TokenClaims`).
//! zauth signs `EdDSA` (Ed25519) tokens with a `kid`, issues `aud` as an array,
//! sets `iat == nbf` and `exp = iat + 900` by default, and its server defaults
//! the audience to `zero-vault` (`crates/zid-server/src/config.rs`).
//!
//! This module is not mounted anywhere. It checks a token against a fixed key
//! (the public RFC 8032 section 7.1 test key), a fixed clock and a sample,
//! non-billing audience, then resolves the identity through an independent
//! fixture table. The result is a [`HolderRecord`]: who holds a native account.
//! It never carries or implies operator permission, and token `scope` or
//! `capabilities` are not consulted for authorization.

use std::collections::HashSet;

use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use uuid::Uuid;
use z_billing_core::UserId;

/// zauth's default access-token TTL in seconds (`service/mod.rs`).
const ACCESS_TOKEN_TTL: u64 = 900;

/// The zauth server's default audience. Tokens for it must never be accepted here.
const ZERO_VAULT_AUDIENCE: &str = "zero-vault";

/// Claims as issued by zauth's `build_token_claims`. Every field is required:
/// none has a serde default, so a missing claim fails deserialization, and a
/// string `aud` does not deserialize into `Vec<String>`.
#[derive(Debug, Deserialize)]
#[allow(dead_code)] // jti, scope and capabilities are required but not used for decisions.
struct TokenClaims {
    iss: String,
    sub: String,
    aud: Vec<String>,
    iat: u64,
    exp: u64,
    nbf: u64,
    jti: String,
    machine_id: String,
    namespace_id: String,
    session_id: String,
    capabilities: Vec<String>,
    scope: Vec<String>,
    revocation_epoch: u64,
}

/// One row of the independent identity-to-billing binding table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Binding {
    issuer: String,
    namespace_id: Uuid,
    identity_id: Uuid,
    account: UserId,
    stripe_customer: String,
}

/// A verified holder of one native billing account. Deliberately has no role,
/// scope or permission field: holding an account is not operator permission.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HolderRecord {
    identity_id: Uuid,
    account: UserId,
    stripe_customer: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Denied {
    Malformed,
    Algorithm,
    KeyId,
    Signature,
    Claims,
    Issuer,
    Audience,
    Time,
    Namespace,
    Unbound,
    DuplicateBinding,
    ConflictingBinding,
    ReverseCollision,
}

struct Verifier {
    issuer: String,
    audience: String,
    kid: String,
    key: DecodingKey,
    namespace_id: Uuid,
    /// Fixed clock (unix seconds); never the system time.
    now: u64,
    bindings: Vec<Binding>,
}

impl Verifier {
    fn verify(&self, token: &str) -> Result<HolderRecord, Denied> {
        if self.audience == ZERO_VAULT_AUDIENCE {
            return Err(Denied::Audience);
        }
        let header = decode_header(token).map_err(|_| Denied::Malformed)?;
        if header.alg != Algorithm::EdDSA {
            return Err(Denied::Algorithm);
        }
        if header.kid.as_deref() != Some(self.kid.as_str()) {
            return Err(Denied::KeyId);
        }

        // Signature and structure only; issuer, audience and time are checked
        // below against this verifier's own expectations and fixed clock.
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.algorithms = vec![Algorithm::EdDSA];
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.validate_aud = false;
        validation.leeway = 0;
        validation.set_required_spec_claims(&["exp", "nbf", "iss", "aud", "sub"]);
        let claims = match decode::<TokenClaims>(token, &self.key, &validation) {
            Ok(data) => data.claims,
            Err(e) => {
                use jsonwebtoken::errors::ErrorKind;
                return Err(match e.kind() {
                    ErrorKind::InvalidSignature => Denied::Signature,
                    ErrorKind::Json(_) | ErrorKind::MissingRequiredClaim(_) => Denied::Claims,
                    _ => Denied::Malformed,
                });
            }
        };

        if claims.iss != self.issuer {
            return Err(Denied::Issuer);
        }
        if claims.aud.iter().any(|a| a == ZERO_VAULT_AUDIENCE)
            || !claims.aud.contains(&self.audience)
        {
            return Err(Denied::Audience);
        }
        let window_ok = claims.iat <= claims.nbf
            && claims.nbf < claims.exp
            && claims.exp - claims.iat <= ACCESS_TOKEN_TTL
            && claims.nbf <= self.now
            && self.now < claims.exp;
        if !window_ok {
            return Err(Denied::Time);
        }
        let identity_id = Uuid::parse_str(&claims.sub).map_err(|_| Denied::Claims)?;
        for id in [&claims.machine_id, &claims.session_id] {
            Uuid::parse_str(id).map_err(|_| Denied::Claims)?;
        }
        if claims.jti.is_empty() {
            return Err(Denied::Claims);
        }
        let namespace_id = Uuid::parse_str(&claims.namespace_id).map_err(|_| Denied::Claims)?;
        if namespace_id != self.namespace_id {
            return Err(Denied::Namespace);
        }
        self.resolve(&claims.iss, namespace_id, identity_id)
    }

    /// Resolve (issuer, namespace, subject) to exactly one account and customer.
    fn resolve(&self, issuer: &str, namespace_id: Uuid, identity_id: Uuid) -> Result<HolderRecord, Denied> {
        let key = |b: &Binding| (b.issuer.clone(), b.namespace_id, b.identity_id);
        let wanted = (issuer.to_owned(), namespace_id, identity_id);
        let rows: Vec<&Binding> = self.bindings.iter().filter(|b| key(b) == wanted).collect();
        let row = match rows.as_slice() {
            [] => return Err(Denied::Unbound),
            [row] => *row,
            [first, rest @ ..] if rest.iter().all(|r| r == first) => {
                return Err(Denied::DuplicateBinding)
            }
            _ => return Err(Denied::ConflictingBinding),
        };
        // The account and customer must not be bound to any other identity.
        let others: HashSet<_> = self
            .bindings
            .iter()
            .filter(|b| b.account == row.account || b.stripe_customer == row.stripe_customer)
            .map(key)
            .collect();
        if others.len() != 1 {
            return Err(Denied::ReverseCollision);
        }
        Ok(HolderRecord {
            identity_id,
            account: row.account,
            stripe_customer: row.stripe_customer.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};
    use serde_json::{json, Value};

    // RFC 8032 section 7.1, TEST 1 and TEST 2 (public test vectors, not secrets).
    const TEST1_SECRET: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    const TEST1_PUBLIC: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    const TEST2_SECRET: &str = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb";

    const ISSUER: &str = "https://zid.example.test";
    const AUDIENCE: &str = "sample-console";
    const KID: &str = "rfc8032-test-1";
    const NOW: u64 = 1_700_000_000;
    const NAMESPACE: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_NAMESPACE: &str = "22222222-2222-4222-8222-222222222222";
    const IDENTITY: &str = "33333333-3333-4333-8333-333333333333";
    const OTHER_IDENTITY: &str = "44444444-4444-4444-8444-444444444444";
    const ACCOUNT: &str = "55555555-5555-4555-8555-555555555555";
    const OTHER_ACCOUNT: &str = "66666666-6666-4666-8666-666666666666";
    const CUSTOMER: &str = "cus_fixture_holder";

    /// PKCS#8 v1 wrapper for a raw Ed25519 seed, as zauth's `sign_jwt_with_key` builds it.
    fn signing_key(secret_hex: &str) -> EncodingKey {
        let mut der = vec![
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        der.extend(hex::decode(secret_hex).unwrap());
        EncodingKey::from_ed_der(&der)
    }

    fn uuid(s: &str) -> Uuid {
        Uuid::parse_str(s).unwrap()
    }

    fn binding(identity: &str, account: &str, customer: &str) -> Binding {
        Binding {
            issuer: ISSUER.into(),
            namespace_id: uuid(NAMESPACE),
            identity_id: uuid(identity),
            account: account.parse().unwrap(),
            stripe_customer: customer.into(),
        }
    }

    fn verifier(bindings: Vec<Binding>) -> Verifier {
        Verifier {
            issuer: ISSUER.into(),
            audience: AUDIENCE.into(),
            kid: KID.into(),
            key: DecodingKey::from_ed_der(&hex::decode(TEST1_PUBLIC).unwrap()),
            namespace_id: uuid(NAMESPACE),
            now: NOW,
            bindings,
        }
    }

    fn bound() -> Verifier {
        verifier(vec![binding(IDENTITY, ACCOUNT, CUSTOMER)])
    }

    fn claims() -> Value {
        let iat = NOW - 60;
        json!({
            "iss": ISSUER,
            "sub": IDENTITY,
            "aud": [AUDIENCE],
            "iat": iat,
            "nbf": iat,
            "exp": iat + ACCESS_TOKEN_TTL,
            "jti": "77777777-7777-4777-8777-777777777777",
            "machine_id": "88888888-8888-4888-8888-888888888888",
            "namespace_id": NAMESPACE,
            "session_id": "99999999-9999-4999-8999-999999999999",
            "capabilities": ["operator", "admin"],
            "scope": ["billing:operate"],
            "revocation_epoch": 0
        })
    }

    fn sign_with(claims: &Value, secret: &str, kid: Option<&str>) -> String {
        let mut header = Header::new(Algorithm::EdDSA);
        header.kid = kid.map(str::to_owned);
        encode(&header, claims, &signing_key(secret)).unwrap()
    }

    fn sign(claims: &Value) -> String {
        sign_with(claims, TEST1_SECRET, Some(KID))
    }

    fn with(field: &str, value: Value) -> Value {
        let mut c = claims();
        c[field] = value;
        c
    }

    #[test]
    fn valid_token_resolves_to_one_holder_record_only() {
        let record = bound().verify(&sign(&claims())).unwrap();
        assert_eq!(
            record,
            HolderRecord {
                identity_id: uuid(IDENTITY),
                account: ACCOUNT.parse().unwrap(),
                stripe_customer: CUSTOMER.into(),
            }
        );
        // Operator-looking capabilities and scope do not change the result type:
        // a HolderRecord has no permission field to carry them.
    }

    #[test]
    fn wrong_signer_kid_and_alg_are_denied() {
        let v = bound();
        assert_eq!(v.verify(&sign_with(&claims(), TEST2_SECRET, Some(KID))), Err(Denied::Signature));
        assert_eq!(v.verify(&sign_with(&claims(), TEST1_SECRET, Some("other-kid"))), Err(Denied::KeyId));
        assert_eq!(v.verify(&sign_with(&claims(), TEST1_SECRET, None)), Err(Denied::KeyId));

        let mut hs = Header::new(Algorithm::HS256);
        hs.kid = Some(KID.into());
        let token = encode(&hs, &claims(), &EncodingKey::from_secret(TEST1_PUBLIC.as_bytes())).unwrap();
        assert_eq!(v.verify(&token), Err(Denied::Algorithm));

        // A valid token with its signature swapped for another valid token's.
        let good = sign(&claims());
        let other = sign(&with("jti", json!("another")));
        let (body, _) = good.rsplit_once('.').unwrap();
        let (_, sig) = other.rsplit_once('.').unwrap();
        assert_eq!(v.verify(&format!("{body}.{sig}")), Err(Denied::Signature));
    }

    #[test]
    fn legacy_test_token_is_denied() {
        let v = bound();
        assert_eq!(v.verify(&format!("test-token:{ACCOUNT}")), Err(Denied::Malformed));
        assert_eq!(v.verify(""), Err(Denied::Malformed));
    }

    #[test]
    fn wrong_issuer_and_audience_are_denied() {
        let v = bound();
        assert_eq!(v.verify(&sign(&with("iss", json!("https://zid.zero.tech")))), Err(Denied::Issuer));
        assert_eq!(v.verify(&sign(&with("aud", json!(["other"])))), Err(Denied::Audience));
        assert_eq!(v.verify(&sign(&with("aud", json!([])))), Err(Denied::Audience));
        assert_eq!(v.verify(&sign(&with("aud", json!([ZERO_VAULT_AUDIENCE])))), Err(Denied::Audience));
        assert_eq!(
            v.verify(&sign(&with("aud", json!([AUDIENCE, ZERO_VAULT_AUDIENCE])))),
            Err(Denied::Audience)
        );
        // zauth issues aud as an array; a bare string is a different contract.
        assert_eq!(v.verify(&sign(&with("aud", json!(AUDIENCE)))), Err(Denied::Claims));

        let mut vault = bound();
        vault.audience = ZERO_VAULT_AUDIENCE.into();
        assert_eq!(vault.verify(&sign(&with("aud", json!([ZERO_VAULT_AUDIENCE])))), Err(Denied::Audience));
    }

    #[test]
    fn bad_times_are_denied() {
        let v = bound();
        let window = |iat: u64, nbf: u64, exp: u64| {
            let mut c = claims();
            c["iat"] = json!(iat);
            c["nbf"] = json!(nbf);
            c["exp"] = json!(exp);
            v.verify(&sign(&c))
        };
        assert!(window(NOW - ACCESS_TOKEN_TTL + 1, NOW - ACCESS_TOKEN_TTL + 1, NOW + 1).is_ok());
        assert_eq!(window(NOW - ACCESS_TOKEN_TTL, NOW - ACCESS_TOKEN_TTL, NOW), Err(Denied::Time)); // exp == now
        assert_eq!(window(NOW - 1000, NOW - 1000, NOW - 100), Err(Denied::Time)); // expired
        assert_eq!(window(NOW + 10, NOW + 10, NOW + 100), Err(Denied::Time)); // not yet valid
        assert_eq!(window(NOW - 10, NOW + 10, NOW + 100), Err(Denied::Time)); // nbf in future
        assert_eq!(window(NOW - 10, NOW - 20, NOW + 100), Err(Denied::Time)); // nbf before iat
        assert_eq!(window(NOW - 10, NOW - 10, NOW - 10 + ACCESS_TOKEN_TTL + 1), Err(Denied::Time)); // > TTL
        assert_eq!(window(NOW - 10, NOW - 10, NOW - 10), Err(Denied::Time)); // empty window
    }

    #[test]
    fn every_claim_is_required() {
        let v = bound();
        for field in [
            "iss", "sub", "aud", "iat", "nbf", "exp", "jti", "machine_id", "namespace_id",
            "session_id", "capabilities", "scope", "revocation_epoch",
        ] {
            let mut c = claims();
            c.as_object_mut().unwrap().remove(field);
            assert_eq!(v.verify(&sign(&c)), Err(Denied::Claims), "missing {field}");
        }
        for (field, bad) in [
            ("sub", json!("auth0|not-a-uuid")),
            ("machine_id", json!("x")),
            ("session_id", json!("x")),
            ("namespace_id", json!("x")),
            ("jti", json!("")),
            ("revocation_epoch", json!("0")),
        ] {
            assert_eq!(v.verify(&sign(&with(field, bad))), Err(Denied::Claims), "bad {field}");
        }
    }

    #[test]
    fn wrong_namespace_is_denied() {
        assert_eq!(
            bound().verify(&sign(&with("namespace_id", json!(OTHER_NAMESPACE)))),
            Err(Denied::Namespace)
        );
        // The table is keyed on namespace too: a row for another namespace does not bind.
        let mut row = binding(IDENTITY, ACCOUNT, CUSTOMER);
        row.namespace_id = uuid(OTHER_NAMESPACE);
        assert_eq!(verifier(vec![row]).verify(&sign(&claims())), Err(Denied::Unbound));
    }

    #[test]
    fn missing_or_ambiguous_bindings_are_denied() {
        let token = sign(&claims());
        assert_eq!(verifier(vec![]).verify(&token), Err(Denied::Unbound));
        assert_eq!(
            verifier(vec![binding(OTHER_IDENTITY, ACCOUNT, CUSTOMER)]).verify(&sign(&claims())),
            Err(Denied::Unbound)
        );
        let mut other_issuer = binding(IDENTITY, ACCOUNT, CUSTOMER);
        other_issuer.issuer = "https://zid.zero.tech".into();
        assert_eq!(verifier(vec![other_issuer]).verify(&token), Err(Denied::Unbound));

        let row = binding(IDENTITY, ACCOUNT, CUSTOMER);
        assert_eq!(verifier(vec![row.clone(), row.clone()]).verify(&token), Err(Denied::DuplicateBinding));
        assert_eq!(
            verifier(vec![row.clone(), binding(IDENTITY, OTHER_ACCOUNT, "cus_other")]).verify(&token),
            Err(Denied::ConflictingBinding)
        );
        assert_eq!(
            verifier(vec![row.clone(), binding(IDENTITY, ACCOUNT, "cus_other")]).verify(&token),
            Err(Denied::ConflictingBinding)
        );
        // Reverse collisions: the same account or customer bound to another identity.
        assert_eq!(
            verifier(vec![row.clone(), binding(OTHER_IDENTITY, ACCOUNT, "cus_other")]).verify(&token),
            Err(Denied::ReverseCollision)
        );
        assert_eq!(
            verifier(vec![row.clone(), binding(OTHER_IDENTITY, OTHER_ACCOUNT, CUSTOMER)]).verify(&token),
            Err(Denied::ReverseCollision)
        );
        // An unrelated row for someone else does not disturb resolution.
        assert!(verifier(vec![row, binding(OTHER_IDENTITY, OTHER_ACCOUNT, "cus_other")])
            .verify(&token)
            .is_ok());
    }
}
