//! Sample session, integration and policy records.

use uuid::Uuid;
use zid_integrations::{
    ApiKeyRecord, DeliveryStatus, EventType, IntegrationService, RevocationEvent, Scope,
    WebhookConfig, WebhookDeliveryLog,
};
use zid_policy::{LimitState, ReputationRecord};
use zid_sessions::{sha256, JwtSigningKey, KeyStatus, RefreshTokenRecord, Session};

use super::samples::NOW;

pub const REVOKED_REASON: &str = "stored-types revoked by operator";
pub const SERVICE_NAME: &str = "stored-types-billing-service";
pub const WEBHOOK_URL: &str = "https://hooks.stored-types.example/zid";
pub const WEBHOOK_ERROR: &str = "stored-types upstream timed out";

pub fn session(session_id: Uuid, identity_id: Uuid) -> Session {
    Session {
        session_id,
        identity_id,
        machine_id: Uuid::new_v4(),
        namespace_id: Uuid::new_v4(),
        token_family_id: Uuid::new_v4(),
        created_at: NOW,
        expires_at: NOW + 2_592_000,
        last_activity_at: NOW + 30,
        revoked: true,
        revoked_at: Some(NOW + 60),
        revoked_reason: Some(REVOKED_REASON.to_string()),
    }
}

pub fn refresh_token(token_family_id: Uuid, generation: u32) -> RefreshTokenRecord {
    RefreshTokenRecord {
        token_hash: sha256(b"stored-types refresh token"),
        session_id: Uuid::new_v4(),
        machine_id: Uuid::new_v4(),
        token_family_id,
        generation,
        created_at: NOW,
        expires_at: NOW + 2_592_000,
        used: true,
        used_at: Some(NOW + 5),
        revoked: true,
        revoked_at: Some(NOW + 6),
        revoked_reason: Some(REVOKED_REASON.to_string()),
    }
}

/// Session service family index key: token family id || generation (BE).
pub fn family_key(token_family_id: Uuid, generation: u32) -> Vec<u8> {
    let mut key = token_family_id.as_bytes().to_vec();
    key.extend_from_slice(&generation.to_be_bytes());
    key
}

pub fn signing_key() -> JwtSigningKey {
    JwtSigningKey {
        key_id: *Uuid::new_v4().as_bytes(),
        epoch: 4,
        private_key_encrypted: vec![0xE1; 48],
        private_key_nonce: [0x24; 24],
        public_key: [0x7F; 32],
        created_at: NOW,
        expires_at: Some(NOW + 7_776_000),
        status: KeyStatus::Rotating,
    }
}

pub fn integration_service(service_id: Uuid) -> IntegrationService {
    IntegrationService {
        service_id,
        service_name: SERVICE_NAME.to_string(),
        client_cert_fingerprint: [0xCF; 32],
        namespace_filter: vec![Uuid::new_v4(), Uuid::new_v4()],
        scopes: vec![Scope::EventsMachineRevoked, Scope::AuthIntrospect],
        webhook_config: Some(WebhookConfig {
            url: WEBHOOK_URL.to_string(),
            secret: [0x5C; 32],
            enabled: true,
        }),
        created_at: NOW,
        last_used_at: Some(NOW + 3),
        revoked: false,
        revoked_at: None,
    }
}

pub fn api_key_record(service_id: Uuid) -> ApiKeyRecord {
    ApiKeyRecord {
        service_id,
        key_id: Uuid::new_v4(),
        created_at: NOW,
        expires_at: Some(NOW + 3600),
    }
}

pub fn revocation_event(namespace_id: Uuid, sequence: u64) -> RevocationEvent {
    RevocationEvent {
        event_id: Uuid::new_v4(),
        event_type: EventType::SessionRevoked,
        namespace_id,
        identity_id: Uuid::new_v4(),
        machine_id: Some(Uuid::new_v4()),
        session_id: Some(Uuid::new_v4()),
        sequence,
        timestamp: NOW,
        reason: REVOKED_REASON.to_string(),
    }
}

/// Integrations service event key: namespace id || sequence (BE).
pub fn revocation_key(namespace_id: Uuid, sequence: u64) -> Vec<u8> {
    let mut key = namespace_id.as_bytes().to_vec();
    key.extend_from_slice(&sequence.to_be_bytes());
    key
}

pub fn delivery_log(service_id: Uuid, event_id: Uuid) -> WebhookDeliveryLog {
    WebhookDeliveryLog {
        delivery_id: Uuid::new_v4(),
        service_id,
        event_id,
        attempt: 2,
        status: DeliveryStatus::Retrying,
        attempted_at: NOW,
        next_attempt_at: Some(NOW + 30),
        abandoned_at: None,
        http_status: Some(503),
        error_message: Some(WEBHOOK_ERROR.to_string()),
    }
}

pub fn reputation(identity_id: Uuid) -> ReputationRecord {
    ReputationRecord {
        identity_id,
        score: 37,
        successful_attempts: 12,
        failed_attempts: 9,
        last_updated: NOW,
    }
}

pub fn limit_state() -> LimitState {
    LimitState {
        attempts: 4,
        window_start: NOW,
        window_seconds: 60,
        max_attempts: 10,
        last_seen: NOW + 7,
    }
}
