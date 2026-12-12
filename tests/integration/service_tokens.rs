//! zauth service tokens over HTTP: aura-gateway signs in with its machine
//! key for zpay's audience (`z-billing`) and refreshes, exactly as it will
//! in production, and zpay checks each token exactly as
//! `zero_sign_in.rs` does (JWKS signature, issuer, audience, lifetime, then
//! `POST /v1/auth/introspect`). Then every refusal, and the existing
//! sign-in unchanged.
//!
//! Each test runs the real HTTP server in-process on an ephemeral port with
//! its own fresh Postgres database (see `zid_storage::testing`).

use base64::Engine;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use std::net::SocketAddr;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key, sign_as_identity,
    sign_as_machine, Challenge, MachineKeyCapabilities, MachineKeyPair, SignaturePurpose,
};
use zid_server::config::{Config, StorageConfig};
use zid_server::service_clients::{ServiceClient, ServiceClients};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

/// zpay's audience and zauth's own (`embedded_config`).
const Z_BILLING: &str = "z-billing";
const ZERO_VAULT: &str = "zero-vault";
const ISSUER: &str = "https://zid.zero.tech";
const MASTER_KEY: [u8; 32] = [9u8; 32];

/// The service machine key: sign in (and sign its challenges) only.
const SERVICE_CAPABILITIES: MachineKeyCapabilities =
    MachineKeyCapabilities::AUTHENTICATE.union(MachineKeyCapabilities::SIGN);
const PERSON_CAPABILITIES: MachineKeyCapabilities = MachineKeyCapabilities::FULL_DEVICE;

struct Server {
    base: String,
    http: Client,
}

/// An identity with one machine key.
struct Machine {
    machine_id: Uuid,
    key: MachineKeyPair,
}

/// `SERVICE_CLIENTS` with aura-gateway as `identity_id`.
fn aura_gateway(identity_id: Uuid, disabled: bool) -> Vec<ServiceClient> {
    vec![ServiceClient {
        client_id: "aura-gateway".to_string(),
        identity_id,
        audience: Z_BILLING.to_string(),
        disabled,
    }]
}

fn config(
    address: SocketAddr,
    storage: StorageConfig,
    clients: Vec<ServiceClient>,
) -> AnyResult<Config> {
    let mut config = zid_server::embedded_config(address, MASTER_KEY, storage);
    config.service_clients = ServiceClients::new(clients, ZERO_VAULT)?;
    // Requests may name their client address, so a test can spread its
    // requests over many addresses instead of one per-IP window.
    config.trusted_proxies = vec!["127.0.0.1".parse()?];
    Ok(config)
}

impl Server {
    /// A server on a fresh database where `gateway` is aura-gateway.
    async fn start(gateway: Uuid) -> AnyResult<(Self, String)> {
        let url = zid_storage::testing::fresh_database_url().await?;
        let server = Self::start_on(&url, aura_gateway(gateway, false)).await?;
        Ok((server, url))
    }

    /// A server on the database at `url`, same keys.
    async fn start_on(url: &str, clients: Vec<ServiceClient>) -> AnyResult<Self> {
        let storage = StorageConfig::Postgres(zid_storage::testing::test_config(url));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = zid_server::start(listener, config(address, storage, clients)?).await?;
        tokio::spawn(server.run());
        Ok(Self {
            base: format!("http://{address}"),
            http: Client::new(),
        })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        token: Option<&str>,
    ) -> (StatusCode, Value) {
        self.send_from(method, path, body, token, None).await
    }

    async fn send_from(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        token: Option<&str>,
        client_ip: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if let Some(body) = body {
            request = request.json(body);
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(ip) = client_ip {
            request = request.header("X-Forwarded-For", ip);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    /// Create a self-sovereign identity with id `identity_id` and one
    /// machine key, the way `zid-client create-service-identity` does.
    async fn create_identity(
        &self,
        identity_id: Uuid,
        capabilities: MachineKeyCapabilities,
    ) -> AnyResult<Machine> {
        let neural_key = generate_neural_key()?;
        let (verifying_key, identity_key) =
            derive_identity_signing_keypair(&neural_key, &identity_id)?;
        let machine_id = Uuid::new_v4();
        let root = generate_neural_key()?;
        let key = derive_machine_keypair(&root, &identity_id, &machine_id, 0, capabilities)?;
        let created_at = chrono::Utc::now().timestamp() as u64;
        let message = canonicalize_identity_creation_message(
            &identity_id,
            &verifying_key,
            &machine_id,
            &key.public_key().to_bytes(),
            created_at,
        );
        let signature =
            sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message)?;
        let body = json!({
            "identity_id": identity_id,
            "identity_signing_public_key": hex::encode(&verifying_key),
            "authorization_signature": hex::encode(signature),
            "machine_key": {
                "machine_id": machine_id,
                "public_key": hex::encode(key.public_key().to_bytes()),
                "capabilities": capabilities.to_string_vec(),
                "device_name": "aura-gateway",
                "device_platform": "service",
            },
            "namespace_name": "aura-gateway",
            "created_at": created_at,
        });
        let (status, response) = self
            .send(Method::POST, "/v1/identity", Some(&body), None)
            .await;
        assert!(status.is_success(), "create identity: {status} {response}");
        Ok(Machine { machine_id, key })
    }

    /// `GET /v1/auth/challenge`, sign it, `POST /v1/auth/login/machine`
    /// with `audience` (none: a normal sign-in).
    async fn login(&self, machine: &Machine, audience: Option<&str>) -> (StatusCode, Value) {
        let path = format!("/v1/auth/challenge?machine_id={}", machine.machine_id);
        let (status, body) = self.send(Method::GET, &path, None, None).await;
        assert!(status.is_success(), "challenge: {status} {body}");
        let challenge_json = base64::engine::general_purpose::STANDARD
            .decode(body["challenge"].as_str().unwrap_or_default())
            .expect("challenge base64");
        let challenge: Challenge = serde_json::from_slice(&challenge_json).expect("challenge");
        let signature = sign_as_machine(
            &machine.key,
            SignaturePurpose::MachineChallenge,
            &canonicalize_challenge(&challenge),
        )
        .expect("sign challenge");
        let mut login = json!({
            "machine_id": machine.machine_id,
            "challenge_id": body["challenge_id"],
            "signature": hex::encode(signature),
        });
        if let Some(audience) = audience {
            login["audience"] = json!(audience);
        }
        self.send(Method::POST, "/v1/auth/login/machine", Some(&login), None)
            .await
    }

    async fn refresh(&self, session: &Value, machine: &Machine) -> (StatusCode, Value) {
        let body = json!({
            "refresh_token": session["refresh_token"],
            "session_id": session["session_id"],
            "machine_id": machine.machine_id,
        });
        self.send(Method::POST, "/v1/auth/refresh", Some(&body), None)
            .await
    }

    /// zpay's session check (`confirm_active`): the token as bearer and in
    /// the body.
    async fn introspect_as_zpay(
        &self,
        token: &str,
        client_ip: Option<&str>,
    ) -> (StatusCode, Value) {
        let body = json!({ "token": token });
        self.send_from(
            Method::POST,
            "/v1/auth/introspect",
            Some(&body),
            Some(token),
            client_ip,
        )
        .await
    }

    /// zpay's whole check of a service token: offline checks against the
    /// JWKS, then introspection. Returns the subject on success.
    async fn zpay_accepts(&self, token: &str) -> Option<Uuid> {
        let (_, jwks) = self
            .send(Method::GET, "/.well-known/jwks.json", None, None)
            .await;
        let header = decode_header(token).ok()?;
        if header.alg != Algorithm::EdDSA {
            return None;
        }
        let kid = header.kid?;
        let jwk = jwks["keys"]
            .as_array()?
            .iter()
            .find(|key| key["kid"] == kid.as_str())?;
        let key = DecodingKey::from_ed_components(jwk["x"].as_str()?).ok()?;
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.set_issuer(&[ISSUER]);
        validation.set_audience(&[Z_BILLING]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub", "nbf"]);
        let claims = decode::<Value>(token, &key, &validation).ok()?.claims;
        let aud = claims["aud"].as_array()?;
        if aud.iter().any(|a| a == ZERO_VAULT) {
            return None;
        }
        let lifetime = claims["exp"].as_u64()? - claims["iat"].as_u64()?;
        if lifetime > 900 || claims["iat"] != claims["nbf"] {
            return None;
        }
        for claim in [
            "jti",
            "machine_id",
            "namespace_id",
            "session_id",
            "capabilities",
            "scope",
            "revocation_epoch",
        ] {
            claims.get(claim)?;
        }
        let subject: Uuid = claims["sub"].as_str()?.parse().ok()?;
        let (status, body) = self.introspect_as_zpay(token, None).await;
        (status == StatusCode::OK
            && body["active"] == true
            && body["identity_id"] == subject.to_string())
        .then_some(subject)
    }
}

fn claims(token: &str) -> Value {
    let payload = token.split('.').nth(1).expect("JWT payload");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .expect("payload base64");
    serde_json::from_slice(&bytes).expect("payload JSON")
}

fn token(body: &Value) -> &str {
    body["access_token"].as_str().expect("access_token")
}

#[tokio::test]
async fn aura_gateway_signs_in_refreshes_and_zpay_accepts_its_tokens() -> TestResult {
    let gateway_id = Uuid::new_v4();
    let (server, _url) = Server::start(gateway_id).await?;
    let gateway = server
        .create_identity(gateway_id, SERVICE_CAPABILITIES)
        .await?;

    let (status, session) = server.login(&gateway, Some(Z_BILLING)).await;
    assert_eq!(status, StatusCode::OK, "service sign-in: {session}");
    assert!(session["refresh_token"]
        .as_str()
        .is_some_and(|t| !t.is_empty()));
    assert!(session["expires_at"].is_string());
    assert_eq!(session["machine_id"], gateway.machine_id.to_string());
    let c = claims(token(&session));
    assert_eq!(c["aud"], json!([Z_BILLING]));
    assert_eq!(c["iss"], ISSUER);
    assert_eq!(c["sub"], gateway_id.to_string());
    assert_eq!(c["session_id"], session["session_id"]);
    assert_eq!(c["capabilities"], json!([]));
    assert_eq!(
        server.zpay_accepts(token(&session)).await,
        Some(gateway_id),
        "zpay's check"
    );

    // zpay's introspection answer, field by field.
    let (status, answer) = server.introspect_as_zpay(token(&session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["active"], true);
    assert_eq!(answer["identity_id"], gateway_id.to_string());

    // A z-billing token is no zauth account token.
    let (status, _) = server
        .send(Method::GET, "/v1/identity", None, Some(token(&session)))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = server
        .send(
            Method::POST,
            "/v1/session/revoke",
            Some(&json!({ "session_id": session["session_id"] })),
            Some(token(&session)),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Refresh keeps the audience, on the same session, and rotates.
    let (status, refreshed) = server.refresh(&session, &gateway).await;
    assert_eq!(status, StatusCode::OK, "refresh: {refreshed}");
    assert_ne!(refreshed["refresh_token"], session["refresh_token"]);
    let c = claims(token(&refreshed));
    assert_eq!(c["aud"], json!([Z_BILLING]));
    assert_eq!(c["session_id"], session["session_id"]);
    assert_eq!(
        server.zpay_accepts(token(&refreshed)).await,
        Some(gateway_id)
    );

    let next = json!({
        "refresh_token": refreshed["refresh_token"],
        "session_id": session["session_id"],
    });
    let (status, again) = server.refresh(&next, &gateway).await;
    assert_eq!(status, StatusCode::OK, "second refresh: {again}");
    assert_eq!(claims(token(&again))["aud"], json!([Z_BILLING]));

    // A spent refresh token is reuse: refused, and the session's family
    // with it.
    let (status, _) = server.refresh(&session, &gateway).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn service_and_person_sign_ins_stay_apart() -> TestResult {
    let gateway_id = Uuid::new_v4();
    let (server, _url) = Server::start(gateway_id).await?;
    let gateway = server
        .create_identity(gateway_id, SERVICE_CAPABILITIES)
        .await?;
    let person = server
        .create_identity(Uuid::new_v4(), PERSON_CAPABILITIES)
        .await?;

    // The service gets no zauth (zero-vault) session, asked for or not.
    for audience in [None, Some(ZERO_VAULT)] {
        let (status, body) = server.login(&gateway, audience).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{audience:?}: {body}");
        assert!(body.get("access_token").is_none());
    }
    // Nor tokens for an audience it is not registered for.
    let (status, _) = server.login(&gateway, Some("z-other")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // A person cannot ask for the service audience.
    let (status, body) = server.login(&person, Some(Z_BILLING)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // People sign in exactly as before: zauth's own audience, capabilities,
    // accepted by the account API and refused by zpay.
    let (status, session) = server.login(&person, None).await;
    assert_eq!(status, StatusCode::OK, "{session}");
    let c = claims(token(&session));
    assert_eq!(c["aud"], json!([ZERO_VAULT]));
    assert!(c["capabilities"]
        .as_array()
        .is_some_and(|caps| !caps.is_empty()));
    let (status, me) = server
        .send(Method::GET, "/v1/identity", None, Some(token(&session)))
        .await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(server.zpay_accepts(token(&session)).await, None);
    let (status, refreshed) = server.refresh(&session, &person).await;
    assert_eq!(status, StatusCode::OK, "{refreshed}");
    assert_eq!(claims(token(&refreshed))["aud"], json!([ZERO_VAULT]));
    Ok(())
}

#[tokio::test]
async fn disabling_the_service_client_cuts_aura_gateway_off() -> TestResult {
    let gateway_id = Uuid::new_v4();
    let (server, url) = Server::start(gateway_id).await?;
    let gateway = server
        .create_identity(gateway_id, SERVICE_CAPABILITIES)
        .await?;
    let (status, session) = server.login(&gateway, Some(Z_BILLING)).await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(server.zpay_accepts(token(&session)).await, Some(gateway_id));

    // The same deployment redeployed with the entry `"disabled": true`.
    let redeployed = Server::start_on(&url, aura_gateway(gateway_id, true)).await?;
    assert_eq!(redeployed.zpay_accepts(token(&session)).await, None);
    let (status, _) = redeployed.refresh(&session, &gateway).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = redeployed.login(&gateway, Some(Z_BILLING)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // It stays a service identity: no zauth session either.
    let (status, _) = redeployed.login(&gateway, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Removing the entry instead also ends its z-billing tokens.
    let removed = Server::start_on(&url, Vec::new()).await?;
    assert_eq!(removed.zpay_accepts(token(&session)).await, None);
    let (status, _) = removed.login(&gateway, Some(Z_BILLING)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

/// zpay introspects on every billing call, so a service's introspections
/// must not run into the per-identity limit (1000 per hour).
#[tokio::test]
async fn service_introspection_is_not_held_to_the_identity_limit() -> TestResult {
    let gateway_id = Uuid::new_v4();
    let (server, _url) = Server::start(gateway_id).await?;
    let gateway = server
        .create_identity(gateway_id, SERVICE_CAPABILITIES)
        .await?;
    let (status, session) = server.login(&gateway, Some(Z_BILLING)).await;
    assert_eq!(status, StatusCode::OK, "{session}");

    // Spread over many client addresses so only the identity limit could
    // refuse (the per-IP window is 100 requests a minute).
    for n in 0..1_010u32 {
        let ip = format!("10.{}.{}.1", n / 50, n % 50);
        let (status, body) = server.introspect_as_zpay(token(&session), Some(&ip)).await;
        assert_eq!(status, StatusCode::OK, "introspection {n}: {body}");
        assert_eq!(body["active"], true, "introspection {n}");
    }
    Ok(())
}
