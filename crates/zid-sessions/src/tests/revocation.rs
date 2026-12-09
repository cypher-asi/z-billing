//! Revocation and refresh-token reuse, against the real Postgres storage.

use super::helpers::*;
use crate::*;
use std::sync::Arc;
use uuid::Uuid;
use zid_storage::{
    column_families::{CF_REFRESH_TOKENS, CF_SESSIONS, CF_SESSIONS_BY_IDENTITY},
    EncryptedStorage, Storage,
};

type TestSessionService = SessionService<EncryptedStorage, TestIdentityService, NoOpEventPublisher>;

struct Fixture {
    storage: Arc<EncryptedStorage>,
    identity_core: Arc<TestIdentityService>,
    service: Arc<TestSessionService>,
}

async fn postgres_fixture() -> Fixture {
    let storage = Arc::new(zid_storage::testing::postgres_test_storage().await.unwrap());
    let identity_core = create_test_identity_service(Arc::clone(&storage));
    let service =
        create_test_session_service(Arc::clone(&storage), Arc::clone(&identity_core)).await;
    Fixture {
        storage,
        identity_core,
        service: Arc::new(service),
    }
}

impl Fixture {
    /// A new identity with one machine: `(identity_id, machine_id, namespace_id)`.
    async fn identity(&self) -> (Uuid, Uuid, Uuid) {
        create_test_identity_with_machine(&self.identity_core).await
    }

    async fn session(&self, identity: (Uuid, Uuid, Uuid)) -> SessionTokens {
        let (identity_id, machine_id, namespace_id) = identity;
        self.service
            .create_session(identity_id, machine_id, namespace_id, vec![], vec![])
            .await
            .unwrap()
    }

    async fn is_active(&self, access_token: &str) -> bool {
        self.service
            .introspect_token(access_token.to_owned(), None)
            .await
            .unwrap()
            .active
    }

    async fn is_revoked(&self, session_id: Uuid) -> bool {
        self.service.get_session(session_id).await.unwrap().revoked
    }

    async fn refresh(&self, tokens: &SessionTokens, machine_id: Uuid) -> Result<SessionTokens> {
        self.service
            .refresh_session(tokens.refresh_token.clone(), tokens.session_id, machine_id)
            .await
    }

    async fn refresh_record(&self, refresh_token: &str) -> RefreshTokenRecord {
        let hash = sha256(refresh_token.as_bytes());
        self.storage
            .get(CF_REFRESH_TOKENS, &hash)
            .await
            .unwrap()
            .unwrap()
    }
}

#[tokio::test]
async fn revoke_all_revokes_every_session_of_the_identity_only() {
    let fx = postgres_fixture().await;
    let (alice, bob) = (fx.identity().await, fx.identity().await);
    let mut alice_sessions = Vec::new();
    for _ in 0..3 {
        alice_sessions.push(fx.session(alice).await);
    }
    let bob_session = fx.session(bob).await;

    fx.service.revoke_all_sessions(alice.0).await.unwrap();

    for tokens in &alice_sessions {
        assert!(fx.is_revoked(tokens.session_id).await);
        assert!(!fx.is_active(&tokens.access_token).await);
        let refreshed = fx.refresh(tokens, alice.1).await;
        assert!(matches!(
            refreshed,
            Err(SessionError::SessionRevoked { .. })
        ));
    }
    assert!(!fx.is_revoked(bob_session.session_id).await);
    assert!(fx.is_active(&bob_session.access_token).await);
}

#[tokio::test]
async fn refresh_token_reuse_cuts_off_the_newer_tokens() {
    let fx = postgres_fixture().await;
    let identity = fx.identity().await;
    let machine_id = identity.1;
    let stolen = fx.session(identity).await;
    // The attacker refreshes first and holds the newer tokens.
    let attacker = fx.refresh(&stolen, machine_id).await.unwrap();
    assert!(fx.is_active(&attacker.access_token).await);

    // The victim presents the same refresh token again.
    let reuse = fx.refresh(&stolen, machine_id).await;
    assert!(matches!(
        reuse,
        Err(SessionError::RefreshTokenReuse { generation: 1, .. })
    ));

    assert!(fx.is_revoked(stolen.session_id).await);
    assert!(!fx.is_active(&attacker.access_token).await);
    assert!(fx.refresh(&attacker, machine_id).await.is_err());
    for token in [&stolen.refresh_token, &attacker.refresh_token] {
        let record = fx.refresh_record(token).await;
        assert!(record.revoked && record.used, "family token left usable");
    }
}

#[tokio::test]
async fn concurrent_refreshes_with_one_token_have_one_winner() {
    const RACERS: usize = 8;
    let fx = postgres_fixture().await;
    let identity = fx.identity().await;
    let tokens = fx.session(identity).await;

    let mut racers = tokio::task::JoinSet::new();
    for _ in 0..RACERS {
        let (service, token) = (Arc::clone(&fx.service), tokens.refresh_token.clone());
        let (session_id, machine_id) = (tokens.session_id, identity.1);
        racers.spawn(async move { service.refresh_session(token, session_id, machine_id).await });
    }
    let (mut successes, mut reuses, mut refused) = (0, 0, 0);
    while let Some(result) = racers.join_next().await {
        match result.unwrap() {
            Ok(_) => successes += 1,
            Err(SessionError::RefreshTokenReuse { .. }) => reuses += 1,
            // A loser that reads the token after an earlier loser revoked
            // the family is refused without a second reuse report.
            Err(SessionError::TokenFamilyRevoked) => refused += 1,
            // The winner can find its session already revoked by a loser.
            Err(SessionError::SessionRevoked { .. }) => {}
            Err(other) => panic!("unexpected refresh error: {other:?}"),
        }
    }
    assert!(successes <= 1, "{successes} refreshes succeeded");
    assert!(reuses >= 1, "the first loser must report reuse");
    assert_eq!(reuses + refused, RACERS - 1, "every loser must be refused");
    assert!(fx.is_revoked(tokens.session_id).await);
}

/// Rows written by earlier releases (the live database) keep this exact
/// form: a bincode `Vec<u8>` key of `identity || session`.
#[tokio::test]
async fn revoke_all_finds_sessions_indexed_by_earlier_releases() {
    let fx = postgres_fixture().await;
    let (identity_id, machine_id, namespace_id) = fx.identity().await;
    let session = Session {
        session_id: Uuid::new_v4(),
        identity_id,
        machine_id,
        namespace_id,
        token_family_id: Uuid::new_v4(),
        created_at: current_timestamp(),
        expires_at: current_timestamp() + 3600,
        last_activity_at: current_timestamp(),
        revoked: false,
        revoked_at: None,
        revoked_reason: None,
    };
    let session_id = session.session_id;
    fx.storage
        .put(CF_SESSIONS, session_id.as_bytes(), &session)
        .await
        .unwrap();
    let mut legacy_key = Vec::with_capacity(32);
    legacy_key.extend_from_slice(identity_id.as_bytes());
    legacy_key.extend_from_slice(session_id.as_bytes());
    fx.storage
        .put(CF_SESSIONS_BY_IDENTITY, &legacy_key, &Vec::<u8>::new())
        .await
        .unwrap();

    fx.service.revoke_all_sessions(identity_id).await.unwrap();

    assert!(fx.is_revoked(session_id).await);
}

#[tokio::test]
async fn revoke_token_family_revokes_every_generation() {
    let fx = postgres_fixture().await;
    let identity = fx.identity().await;
    let first = fx.session(identity).await;
    let second = fx.refresh(&first, identity.1).await.unwrap();
    let family = fx
        .refresh_record(&first.refresh_token)
        .await
        .token_family_id;

    fx.service.revoke_token_family(family).await.unwrap();

    for token in [&first.refresh_token, &second.refresh_token] {
        assert!(fx.refresh_record(token).await.revoked);
    }
    assert!(matches!(
        fx.refresh(&second, identity.1).await,
        Err(SessionError::TokenFamilyRevoked)
    ));
}
