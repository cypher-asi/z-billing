//! Sessions of registered service identities (`SERVICE_CLIENTS`): tokens
//! of the service's audience alone at sign-in and on refresh, accepted only
//! where any audience is, revocable, cut off when the service is no longer
//! registered, and no change for people's sessions and audiences.

use super::helpers::*;
use crate::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_storage::{column_families::CF_SERVICE_SESSIONS, EncryptedStorage, Storage};

const DEFAULT_AUDIENCE: &str = "zero-vault.test";
const AUDIENCE: &str = "z-billing";
const OPERATOR_AUDIENCE: &str = "z-operator";

type Service = SessionService<EncryptedStorage, TestIdentityService, NoOpEventPublisher>;

struct Fixture {
    storage: Arc<EncryptedStorage>,
    identity_core: Arc<TestIdentityService>,
    service: Service,
    /// The registered service identity (aura-gateway) and its machine.
    gateway: (Uuid, Uuid, Uuid),
    /// A person's identity, not registered.
    person: (Uuid, Uuid, Uuid),
}

fn service_with(
    storage: &Arc<EncryptedStorage>,
    identity_core: &Arc<TestIdentityService>,
    grants: Vec<ServiceClientGrant>,
) -> Service {
    SessionService::new(
        Arc::clone(storage),
        Arc::clone(identity_core),
        [42u8; 32],
        "zid.test".to_string(),
        vec![DEFAULT_AUDIENCE.to_string()],
    )
    .with_client_audiences(vec![OPERATOR_AUDIENCE.to_string()])
    .with_service_clients(grants)
}

fn grant(identity_id: Uuid) -> ServiceClientGrant {
    ServiceClientGrant {
        identity_id,
        audience: AUDIENCE.to_string(),
        disabled: false,
    }
}

async fn fixture() -> Fixture {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(Arc::clone(&storage));
    let gateway = create_test_identity_with_machine(&identity_core).await;
    let person = create_test_identity_with_machine(&identity_core).await;
    let service = service_with(&storage, &identity_core, vec![grant(gateway.0)]);
    service.initialize().await.unwrap();
    Fixture {
        storage,
        identity_core,
        service,
        gateway,
        person,
    }
}

impl Fixture {
    async fn service_session(&self) -> SessionTokens {
        let (identity_id, machine_id, namespace_id) = self.gateway;
        self.service
            .create_service_session(identity_id, machine_id, namespace_id, AUDIENCE)
            .await
            .unwrap()
    }

    async fn person_session(&self) -> SessionTokens {
        let (identity_id, machine_id, namespace_id) = self.person;
        self.service
            .create_session(
                identity_id,
                machine_id,
                namespace_id,
                vec!["AUTHENTICATE".to_string()],
                vec!["default".to_string()],
            )
            .await
            .unwrap()
    }

    async fn refresh(&self, tokens: &SessionTokens, machine_id: Uuid) -> Result<SessionTokens> {
        self.service
            .refresh_session(tokens.refresh_token.clone(), tokens.session_id, machine_id)
            .await
    }

    /// Whether `/v1/auth/introspect`'s check reports the token active.
    async fn any_audience_active(&self, token: &str) -> bool {
        self.service
            .introspect_token_any_audience(token.to_string())
            .await
            .unwrap()
            .active
    }

    /// Whether the default check (every other route) reports it active.
    async fn default_active(&self, token: &str) -> bool {
        self.service
            .introspect_token(token.to_string(), None)
            .await
            .unwrap()
            .active
    }
}

fn claims(token: &str) -> serde_json::Value {
    let payload = token.split('.').nth(1).unwrap();
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
}

/// The claims zpay checks: its audience alone, the service identity, every
/// zauth claim, `iat` = `nbf`, at most 900 s.
fn assert_service_claims(token: &str, gateway: (Uuid, Uuid, Uuid), session_id: Uuid) {
    let c = claims(token);
    assert_eq!(c["aud"], serde_json::json!([AUDIENCE]));
    assert_eq!(c["iss"], "zid.test");
    assert_eq!(c["sub"], gateway.0.to_string());
    assert_eq!(c["machine_id"], gateway.1.to_string());
    assert_eq!(c["namespace_id"], gateway.2.to_string());
    assert_eq!(c["session_id"], session_id.to_string());
    assert_eq!(c["capabilities"], serde_json::json!([]));
    assert_eq!(c["scope"], serde_json::json!([]));
    assert!(c["jti"].as_str().is_some_and(|jti| !jti.is_empty()));
    assert!(c["revocation_epoch"].is_u64());
    assert_eq!(c["iat"], c["nbf"]);
    let lifetime = c["exp"].as_u64().unwrap() - c["iat"].as_u64().unwrap();
    assert!(lifetime > 0 && lifetime <= MAX_CLIENT_TOKEN_TTL_SECS);
}

#[tokio::test]
async fn service_sign_in_issues_a_token_of_its_audience_alone() {
    let f = fixture().await;
    let tokens = f.service_session().await;
    assert_service_claims(&tokens.access_token, f.gateway, tokens.session_id);
    assert_eq!(tokens.expires_in, 900);
    assert!(!tokens.refresh_token.is_empty());

    let record: ServiceSessionRecord = f
        .storage
        .get(CF_SERVICE_SESSIONS, tokens.session_id.as_bytes())
        .await
        .unwrap()
        .expect("the session is marked as a service session");
    assert_eq!(record.identity_id, f.gateway.0);
    assert_eq!(record.audience, AUDIENCE);
    let session = f.service.get_session(tokens.session_id).await.unwrap();
    assert_eq!(record.expires_at, session.expires_at);
}

#[tokio::test]
async fn service_token_lifetime_is_capped_at_900_seconds() {
    let (storage, _dir) = create_test_storage();
    let identity_core = create_test_identity_service(Arc::clone(&storage));
    let gateway = create_test_identity_with_machine(&identity_core).await;
    let service = SessionService::with_event_publisher(
        Arc::clone(&storage),
        Arc::clone(&identity_core),
        Arc::new(NoOpEventPublisher),
        [42u8; 32],
        "zid.test".to_string(),
        vec![DEFAULT_AUDIENCE.to_string()],
        3600,
        2_592_000,
    )
    .with_service_clients(vec![grant(gateway.0)]);
    service.initialize().await.unwrap();
    let tokens = service
        .create_service_session(gateway.0, gateway.1, gateway.2, AUDIENCE)
        .await
        .unwrap();
    assert_eq!(tokens.expires_in, MAX_CLIENT_TOKEN_TTL_SECS);
    assert_service_claims(&tokens.access_token, gateway, tokens.session_id);
}

#[tokio::test]
async fn only_a_registered_identity_and_audience_get_a_service_session() {
    let f = fixture().await;
    let (person, person_machine, person_ns) = f.person;
    let unregistered = f
        .service
        .create_service_session(person, person_machine, person_ns, AUDIENCE)
        .await;
    assert!(matches!(unregistered, Err(SessionError::NotServiceClient)));

    let (gateway, machine, ns) = f.gateway;
    for audience in [OPERATOR_AUDIENCE, DEFAULT_AUDIENCE, "z-other"] {
        let wrong = f
            .service
            .create_service_session(gateway, machine, ns, audience)
            .await;
        assert!(
            matches!(wrong, Err(SessionError::NotServiceClient)),
            "{audience}"
        );
    }

    // The machine must be the service's own.
    let foreign_machine = f
        .service
        .create_service_session(gateway, person_machine, ns, AUDIENCE)
        .await;
    assert!(matches!(
        foreign_machine,
        Err(SessionError::MachineNotOwned { .. })
    ));
}

#[tokio::test]
async fn a_service_identity_never_gets_a_default_audience_session() {
    let f = fixture().await;
    let (gateway, machine, ns) = f.gateway;
    let refused = f
        .service
        .create_session(
            gateway,
            machine,
            ns,
            vec!["AUTHENTICATE".to_string()],
            vec!["default".to_string()],
        )
        .await;
    assert!(matches!(refused, Err(SessionError::ServiceIdentity)));
}

#[tokio::test]
async fn a_grant_for_the_default_audience_is_dropped() {
    let f = fixture().await;
    let service = service_with(
        &f.storage,
        &f.identity_core,
        vec![ServiceClientGrant {
            identity_id: f.gateway.0,
            audience: DEFAULT_AUDIENCE.to_string(),
            disabled: false,
        }],
    );
    assert!(!service.is_service_identity(f.gateway.0));
    let (gateway, machine, ns) = f.gateway;
    let refused = service
        .create_service_session(gateway, machine, ns, DEFAULT_AUDIENCE)
        .await;
    assert!(matches!(refused, Err(SessionError::NotServiceClient)));
}

#[tokio::test]
async fn refresh_keeps_the_service_audience_and_rotates() {
    let f = fixture().await;
    let first = f.service_session().await;
    let second = f.refresh(&first, f.gateway.1).await.unwrap();
    assert_eq!(second.session_id, first.session_id);
    assert_eq!(second.expires_in, 900);
    assert_ne!(second.refresh_token, first.refresh_token);
    assert_service_claims(&second.access_token, f.gateway, first.session_id);
    assert!(f.any_audience_active(&second.access_token).await);

    let third = f.refresh(&second, f.gateway.1).await.unwrap();
    assert_service_claims(&third.access_token, f.gateway, first.session_id);

    // Reusing a spent refresh token is detected and ends the family.
    let reuse = f.refresh(&first, f.gateway.1).await;
    assert!(matches!(reuse, Err(SessionError::RefreshTokenReuse { .. })));
    let after_reuse = f.refresh(&third, f.gateway.1).await;
    assert!(after_reuse.is_err());
}

#[tokio::test]
async fn introspection_accepts_service_tokens_only_where_any_audience_is() {
    let f = fixture().await;
    let tokens = f.service_session().await;
    let result = f
        .service
        .introspect_token_any_audience(tokens.access_token.clone())
        .await
        .unwrap();
    assert!(result.active);
    assert_eq!(result.identity_id, f.gateway.0);
    assert_eq!(result.session_id, tokens.session_id);
    assert_eq!(result.aud, Some(vec![AUDIENCE.to_string()]));
    assert!(result.capabilities.is_empty());

    // The default verification behind every other route refuses it.
    assert!(!f.default_active(&tokens.access_token).await);
    // So does a check for another audience.
    let other = f
        .service
        .introspect_token(
            tokens.access_token.clone(),
            Some(DEFAULT_AUDIENCE.to_string()),
        )
        .await
        .unwrap();
    assert!(!other.active);
}

#[tokio::test]
async fn revoking_the_session_ends_service_tokens_and_refresh() {
    let f = fixture().await;
    let tokens = f.service_session().await;
    f.service.revoke_session(tokens.session_id).await.unwrap();
    assert!(!f.any_audience_active(&tokens.access_token).await);
    assert!(f.refresh(&tokens, f.gateway.1).await.is_err());
}

#[tokio::test]
async fn revoking_the_machine_ends_service_tokens_and_refresh() {
    let f = fixture().await;
    let tokens = f.service_session().await;
    let (gateway, machine, _) = f.gateway;
    f.identity_core
        .revoke_machine_key(
            machine,
            gateway,
            machine,
            "key rotated".to_string(),
            "127.0.0.1".to_string(),
            "test".to_string(),
        )
        .await
        .unwrap();
    assert!(!f.any_audience_active(&tokens.access_token).await);
    assert!(matches!(
        f.refresh(&tokens, machine).await,
        Err(SessionError::MachineRevoked)
    ));
}

#[tokio::test]
async fn unregistering_the_service_cuts_it_off() {
    let f = fixture().await;
    let tokens = f.service_session().await;
    assert!(f.any_audience_active(&tokens.access_token).await);

    // Same storage and keys, the service removed from SERVICE_CLIENTS.
    let without = service_with(&f.storage, &f.identity_core, Vec::new());
    without.initialize().await.unwrap();
    let inactive = without
        .introspect_token_any_audience(tokens.access_token.clone())
        .await
        .unwrap();
    assert!(!inactive.active);
    let refused = without
        .refresh_session(tokens.refresh_token.clone(), tokens.session_id, f.gateway.1)
        .await;
    assert!(matches!(refused, Err(SessionError::NotServiceClient)));
}

#[tokio::test]
async fn disabling_the_service_cuts_it_off_and_keeps_it_a_service() {
    let f = fixture().await;
    let tokens = f.service_session().await;
    let mut disabled = grant(f.gateway.0);
    disabled.disabled = true;
    let service = service_with(&f.storage, &f.identity_core, vec![disabled]);
    service.initialize().await.unwrap();
    assert!(service.is_service_identity(f.gateway.0));

    let inactive = service
        .introspect_token_any_audience(tokens.access_token.clone())
        .await
        .unwrap();
    assert!(!inactive.active);
    let refused = service
        .refresh_session(tokens.refresh_token.clone(), tokens.session_id, f.gateway.1)
        .await;
    assert!(matches!(refused, Err(SessionError::NotServiceClient)));
    let (identity, machine, ns) = f.gateway;
    let no_new = service
        .create_service_session(identity, machine, ns, AUDIENCE)
        .await;
    assert!(matches!(no_new, Err(SessionError::NotServiceClient)));
    let no_person = service
        .create_session(identity, machine, ns, Vec::new(), Vec::new())
        .await;
    assert!(matches!(no_person, Err(SessionError::ServiceIdentity)));
}

#[tokio::test]
async fn a_session_opened_before_registration_is_never_active() {
    let f = fixture().await;
    // A person session of an identity that is registered afterwards.
    let unregistered = service_with(&f.storage, &f.identity_core, Vec::new());
    unregistered.initialize().await.unwrap();
    let (identity, machine, ns) = f.gateway;
    let old = unregistered
        .create_session(
            identity,
            machine,
            ns,
            vec!["AUTHENTICATE".to_string()],
            vec!["default".to_string()],
        )
        .await
        .unwrap();
    assert!(
        unregistered
            .introspect_token(old.access_token.clone(), None)
            .await
            .unwrap()
            .active
    );

    assert!(!f.default_active(&old.access_token).await);
    assert!(!f.any_audience_active(&old.access_token).await);
    assert!(matches!(
        f.refresh(&old, machine).await,
        Err(SessionError::ServiceIdentity)
    ));
}

#[tokio::test]
async fn people_and_existing_audiences_are_unchanged() {
    let f = fixture().await;
    let tokens = f.person_session().await;
    let c = claims(&tokens.access_token);
    assert_eq!(c["aud"], serde_json::json!([DEFAULT_AUDIENCE]));
    assert_eq!(c["capabilities"], serde_json::json!(["AUTHENTICATE"]));
    assert!(f.default_active(&tokens.access_token).await);
    assert!(f.any_audience_active(&tokens.access_token).await);
    assert!(!f
        .storage
        .exists(CF_SERVICE_SESSIONS, tokens.session_id.as_bytes())
        .await
        .unwrap());

    let refreshed = f.refresh(&tokens, f.person.1).await.unwrap();
    let c = claims(&refreshed.access_token);
    assert_eq!(c["aud"], serde_json::json!([DEFAULT_AUDIENCE]));
    assert!(c["capabilities"]
        .as_array()
        .is_some_and(|caps| !caps.is_empty()));
    assert!(f.default_active(&refreshed.access_token).await);

    // A registered OAuth client's code flow still works for people.
    let code = f
        .service
        .create_authorization_code(NewAuthorizationCode {
            client_id: "zpay-operator".to_string(),
            redirect_uri: "https://zpay.zero.tech/operator/api/sign-in/callback".to_string(),
            code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string(),
            audience: OPERATOR_AUDIENCE.to_string(),
            session_id: tokens.session_id,
        })
        .await
        .unwrap();
    let issued = f
        .service
        .redeem_authorization_code(CodeExchange {
            code: &code,
            client_id: "zpay-operator",
            redirect_uri: "https://zpay.zero.tech/operator/api/sign-in/callback",
            code_verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        })
        .await
        .unwrap();
    assert!(f.any_audience_active(&issued.access_token).await);
    assert!(!f.default_active(&issued.access_token).await);
}

#[tokio::test]
async fn expired_service_records_are_swept() {
    let f = fixture().await;
    let live = f.service_session().await;
    let stale = f.service_session().await;
    let mut record: ServiceSessionRecord = f
        .storage
        .get(CF_SERVICE_SESSIONS, stale.session_id.as_bytes())
        .await
        .unwrap()
        .unwrap();
    record.expires_at = current_timestamp() - 1;
    f.storage
        .put(CF_SERVICE_SESSIONS, stale.session_id.as_bytes(), &record)
        .await
        .unwrap();

    let stats = f
        .service
        .cleanup_expired(
            current_timestamp(),
            Instant::now() + Duration::from_secs(30),
            0,
        )
        .await
        .unwrap();
    assert_eq!(stats.service_sessions_removed, 1);
    assert!(stats.complete);
    assert!(f
        .storage
        .exists(CF_SERVICE_SESSIONS, live.session_id.as_bytes())
        .await
        .unwrap());
    assert!(!f
        .storage
        .exists(CF_SERVICE_SESSIONS, stale.session_id.as_bytes())
        .await
        .unwrap());
}
