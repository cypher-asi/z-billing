//! Authorization codes for registered OAuth clients: issue, single use,
//! binding to client, redirect URI, PKCE and session, expiry and sweep, and
//! the audience separation of the tokens they become.

use super::helpers::*;
use crate::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use std::sync::Arc;
use uuid::Uuid;
use zid_storage::{column_families::CF_OAUTH_AUTHORIZATION_CODES, EncryptedStorage, Storage};

const CLIENT: &str = "zpay-operator";
const REDIRECT: &str = "https://zpay.zero.tech/operator/api/sign-in/callback";
const AUDIENCE: &str = "z-billing";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

type Service = SessionService<EncryptedStorage, TestIdentityService, NoOpEventPublisher>;

struct Fixture {
    storage: Arc<EncryptedStorage>,
    service: Service,
    identity_id: Uuid,
    session_id: Uuid,
    access_token: String,
}

async fn fixture() -> Fixture {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(Arc::clone(&storage));
    let service = SessionService::new(
        Arc::clone(&storage),
        Arc::clone(&identity_core),
        [42u8; 32],
        "zid.test".to_string(),
        vec!["zero-vault.test".to_string()],
    )
    .with_client_audiences(vec![AUDIENCE.to_string()]);
    service.initialize().await.unwrap();
    let (identity_id, machine_id, namespace_id) =
        create_test_identity_with_machine(&identity_core).await;
    let tokens = service
        .create_session(
            identity_id,
            machine_id,
            namespace_id,
            vec!["AUTHENTICATE".to_string()],
            vec!["default".to_string()],
        )
        .await
        .unwrap();
    Fixture {
        storage,
        service,
        identity_id,
        session_id: tokens.session_id,
        access_token: tokens.access_token,
    }
}

fn new_code(session_id: Uuid) -> NewAuthorizationCode {
    NewAuthorizationCode {
        client_id: CLIENT.to_string(),
        redirect_uri: REDIRECT.to_string(),
        code_challenge: CHALLENGE.to_string(),
        audience: AUDIENCE.to_string(),
        session_id,
    }
}

fn exchange(code: &str) -> CodeExchange<'_> {
    CodeExchange {
        code,
        client_id: CLIENT,
        redirect_uri: REDIRECT,
        code_verifier: VERIFIER,
    }
}

fn invalid_grant<T: std::fmt::Debug>(result: Result<T>) -> &'static str {
    match result {
        Err(SessionError::InvalidGrant(reason)) => reason,
        other => panic!("expected InvalidGrant, got {other:?}"),
    }
}

fn claims(token: &str) -> serde_json::Value {
    let payload = token.split('.').nth(1).unwrap();
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
}

fn stored_key(code: &str) -> String {
    sha256(code.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[tokio::test]
async fn code_redeems_once_for_a_client_token_on_the_same_session() {
    let f = fixture().await;
    let code = f
        .service
        .create_authorization_code(new_code(f.session_id))
        .await
        .unwrap();
    // Only the hash of the code is stored.
    assert!(f
        .storage
        .exists(CF_OAUTH_AUTHORIZATION_CODES, &stored_key(&code))
        .await
        .unwrap());
    assert!(!f
        .storage
        .exists(CF_OAUTH_AUTHORIZATION_CODES, &code)
        .await
        .unwrap());

    let issued = f
        .service
        .redeem_authorization_code(exchange(&code))
        .await
        .unwrap();
    assert!(issued.expires_in <= MAX_CLIENT_TOKEN_TTL_SECS);
    let c = claims(&issued.access_token);
    assert_eq!(c["aud"], serde_json::json!([AUDIENCE]));
    assert_eq!(c["sub"], f.identity_id.to_string());
    assert_eq!(c["session_id"], f.session_id.to_string());
    assert_eq!(c["capabilities"], serde_json::json!([]));
    assert_eq!(c["scope"], serde_json::json!([]));
    let lifetime = c["exp"].as_u64().unwrap() - c["iat"].as_u64().unwrap();
    assert_eq!(lifetime, issued.expires_in);

    let again = f.service.redeem_authorization_code(exchange(&code)).await;
    assert_eq!(invalid_grant(again), "unknown code");
    let unknown = f.service.redeem_authorization_code(exchange("nope")).await;
    assert_eq!(invalid_grant(unknown), "unknown code");
}

#[tokio::test]
async fn mismatched_exchanges_are_refused_and_burn_the_code() {
    let f = fixture().await;
    let other_verifier = "eBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    // (client_id, redirect_uri, code_verifier, expected reason)
    let cases = [
        ("other-client", REDIRECT, VERIFIER, "client mismatch"),
        (
            CLIENT,
            "https://zpay.zero.tech/operator",
            VERIFIER,
            "redirect_uri mismatch",
        ),
        (CLIENT, REDIRECT, other_verifier, "PKCE verifier mismatch"),
        (CLIENT, REDIRECT, CHALLENGE, "PKCE verifier mismatch"),
        (CLIENT, REDIRECT, "short", "PKCE verifier mismatch"),
    ];
    for (client_id, redirect_uri, code_verifier, reason) in cases {
        let code = f
            .service
            .create_authorization_code(new_code(f.session_id))
            .await
            .unwrap();
        let wrong = CodeExchange {
            code: &code,
            client_id,
            redirect_uri,
            code_verifier,
        };
        let refused = f.service.redeem_authorization_code(wrong).await;
        assert_eq!(invalid_grant(refused), reason);
        // A failed attempt consumes the code: the right request fails too.
        let retry = f.service.redeem_authorization_code(exchange(&code)).await;
        assert_eq!(invalid_grant(retry), "unknown code", "{reason}");
    }
}

#[tokio::test]
async fn codes_need_a_live_session_registered_audience_and_s256_challenge() {
    let f = fixture().await;
    let mut other_audience = new_code(f.session_id);
    other_audience.audience = "zero-vault.test".to_string();
    assert!(matches!(
        f.service.create_authorization_code(other_audience).await,
        Err(SessionError::InvalidAudience)
    ));
    let mut plain = new_code(f.session_id);
    plain.code_challenge = VERIFIER.to_string() + "x";
    assert!(matches!(
        f.service.create_authorization_code(plain).await,
        Err(SessionError::InvalidGrant(_))
    ));
    assert!(f
        .service
        .create_authorization_code(new_code(Uuid::new_v4()))
        .await
        .is_err());

    // A session revoked between approval and exchange gets no token.
    let code = f
        .service
        .create_authorization_code(new_code(f.session_id))
        .await
        .unwrap();
    f.service.revoke_session(f.session_id).await.unwrap();
    let refused = f.service.redeem_authorization_code(exchange(&code)).await;
    assert_eq!(invalid_grant(refused), "session ended");
    assert!(f
        .service
        .create_authorization_code(new_code(f.session_id))
        .await
        .is_err());
}

#[tokio::test]
async fn client_tokens_are_refused_by_default_verification() {
    let f = fixture().await;
    let code = f
        .service
        .create_authorization_code(new_code(f.session_id))
        .await
        .unwrap();
    let token = f
        .service
        .redeem_authorization_code(exchange(&code))
        .await
        .unwrap()
        .access_token;

    // The account API's verification (default audience) refuses it.
    let default = f
        .service
        .introspect_token(token.clone(), None)
        .await
        .unwrap();
    assert!(!default.active);
    // Introspection for any registered audience accepts it...
    let any = f
        .service
        .introspect_token_any_audience(token.clone())
        .await
        .unwrap();
    assert!(any.active);
    assert_eq!(any.identity_id, f.identity_id);
    assert_eq!(any.session_id, f.session_id);
    // ...and the user's own token as before.
    let own = f
        .service
        .introspect_token_any_audience(f.access_token.clone())
        .await
        .unwrap();
    assert!(own.active);

    // Revoking the zauth session ends the client token.
    f.service.revoke_session(f.session_id).await.unwrap();
    let after = f
        .service
        .introspect_token_any_audience(token)
        .await
        .unwrap();
    assert!(!after.active);
}

#[tokio::test]
async fn the_default_audience_is_never_a_client_audience() {
    let f = fixture().await;
    let service = SessionService::new(
        Arc::clone(&f.storage),
        create_test_identity_service(Arc::clone(&f.storage)),
        [42u8; 32],
        "zid.test".to_string(),
        vec!["zero-vault.test".to_string()],
    )
    .with_client_audiences(vec!["zero-vault.test".to_string()]);
    let mut request = new_code(f.session_id);
    request.audience = "zero-vault.test".to_string();
    assert!(matches!(
        service.create_authorization_code(request).await,
        Err(SessionError::InvalidAudience)
    ));
}

#[tokio::test]
async fn expired_codes_are_refused_and_swept() {
    let f = fixture().await;
    let redeemed_late = f
        .service
        .create_authorization_code(new_code(f.session_id))
        .await
        .unwrap();
    let never_used = f
        .service
        .create_authorization_code(new_code(f.session_id))
        .await
        .unwrap();
    let mut record: AuthorizationCodeRecord = f
        .storage
        .get(CF_OAUTH_AUTHORIZATION_CODES, &stored_key(&never_used))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        record.expires_at - record.created_at,
        AUTHORIZATION_CODE_TTL_SECS
    );
    // Age both stored records past their lifetime.
    record.expires_at = current_timestamp() - 1;
    for code in [&redeemed_late, &never_used] {
        f.storage
            .put(CF_OAUTH_AUTHORIZATION_CODES, &stored_key(code), &record)
            .await
            .unwrap();
    }

    let refused = f
        .service
        .redeem_authorization_code(exchange(&redeemed_late))
        .await;
    assert_eq!(invalid_grant(refused), "code expired");

    let stats = f
        .service
        .cleanup_expired(
            current_timestamp(),
            std::time::Instant::now() + std::time::Duration::from_secs(30),
            0,
        )
        .await
        .unwrap();
    assert_eq!(
        stats.authorization_codes_removed, 1,
        "the unused stale code"
    );
    let left: Vec<(Vec<u8>, AuthorizationCodeRecord)> = f
        .storage
        .scan_all(CF_OAUTH_AUTHORIZATION_CODES)
        .await
        .unwrap();
    assert!(left.is_empty());
}
