//! Realistic sample records, built the way the services build them.

use uuid::Uuid;
use zid_crypto::{Challenge, EntityType, MachineKeyCapabilities, OpaqueLoginState};
use zid_identity_core::{
    Identity, IdentityNamespaceMembership, IdentityStatus, IdentityTier, IdentityUpgradeRecord,
    MachineKey, Namespace, NamespaceRole,
};
use zid_methods::oauth::{OAuthLink, OAuthProvider, OAuthPurpose, OAuthState};
use zid_methods::{AuthLinkRecord, AuthMethodType, EmailCredential, WalletCredential, WalletType};

pub const NOW: u64 = 1_750_000_000;
pub const EMAIL: &str = "alice.stored-types@example.com";
pub const DEVICE_NAME: &str = "Alice's stored-types laptop";
pub const NAMESPACE_NAME: &str = "stored-types-namespace";
pub const OAUTH_SUBJECT: &str = "google-subject-118273645501";
pub const WALLET: &str = "0x52908400098527886e0f7030069857d2e4169ee7";
pub const FROZEN_REASON: &str = "stored-types frozen reason";

pub fn identity(identity_id: Uuid) -> Identity {
    Identity {
        identity_id,
        identity_signing_public_key: vec![0xA7; 2592],
        status: IdentityStatus::Frozen,
        tier: IdentityTier::SelfSovereign,
        neural_key_commitment: Some([0x3C; 32]),
        created_at: NOW,
        updated_at: NOW + 10,
        frozen_at: Some(NOW + 10),
        frozen_reason: Some(FROZEN_REASON.to_string()),
    }
}

pub fn upgrade_record(identity_id: Uuid) -> IdentityUpgradeRecord {
    IdentityUpgradeRecord {
        identity_id,
        previous_public_key: vec![0xB1; 2592],
        new_public_key: vec![0xB2; 2592],
        neural_key_commitment: [0xB3; 32],
        handover_signature: vec![0xB4; 4627],
        new_key_signature: vec![0xB5; 4627],
        machine_id: Uuid::new_v4(),
        authenticated_at: NOW,
        upgraded_at: NOW + 5,
    }
}

pub fn machine_key(identity_id: Uuid, namespace_id: Uuid) -> MachineKey {
    MachineKey {
        machine_id: Uuid::new_v4(),
        identity_id,
        namespace_id,
        public_key: vec![0x5E; 4160],
        capabilities: MachineKeyCapabilities::FULL_DEVICE,
        epoch: 3,
        created_at: NOW,
        expires_at: Some(NOW + 86_400),
        last_used_at: Some(NOW + 5),
        device_name: DEVICE_NAME.to_string(),
        device_platform: "linux-x86_64".to_string(),
        revoked: true,
        revoked_at: Some(NOW + 20),
    }
}

pub fn namespace(namespace_id: Uuid, owner_identity_id: Uuid) -> Namespace {
    Namespace {
        namespace_id,
        name: NAMESPACE_NAME.to_string(),
        created_at: NOW,
        owner_identity_id,
        active: true,
    }
}

pub fn membership(identity_id: Uuid, namespace_id: Uuid) -> IdentityNamespaceMembership {
    IdentityNamespaceMembership {
        identity_id,
        namespace_id,
        role: NamespaceRole::Admin,
        joined_at: NOW,
    }
}

pub fn email_credential(identity_id: Uuid) -> EmailCredential {
    EmailCredential {
        identity_id,
        email: EMAIL.to_string(),
        opaque_record: vec![0x42; 192],
        created_at: NOW,
        updated_at: NOW,
        email_verified: false,
        verification_token: Some(Uuid::new_v4().to_string()),
    }
}

pub fn challenge(entity_id: Uuid) -> Challenge {
    Challenge {
        challenge_id: Uuid::new_v4(),
        entity_id,
        entity_type: EntityType::Machine,
        purpose: "stored-types-authenticate".to_string(),
        aud: "https://auth.stored-types.example".to_string(),
        iat: NOW,
        exp: NOW + 300,
        nonce: [0x9D; 32],
        used: false,
    }
}

pub fn oauth_state(state: &str, identity_id: Uuid) -> OAuthState {
    OAuthState {
        state: state.to_string(),
        nonce: "stored-types-oidc-nonce-4f1c".to_string(),
        identity_id: Some(identity_id),
        provider: OAuthProvider::Google,
        created_at: NOW,
        expires_at: NOW + 600,
        purpose: OAuthPurpose::Link,
        code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string(),
    }
}

pub fn oauth_link(identity_id: Uuid) -> OAuthLink {
    OAuthLink {
        link_id: Uuid::new_v4(),
        identity_id,
        provider: OAuthProvider::Google,
        provider_user_id: OAUTH_SUBJECT.to_string(),
        provider_email: Some(EMAIL.to_string()),
        email_verified: Some(true),
        display_name: Some("Alice Stored".to_string()),
        linked_at: NOW,
        last_auth_at: NOW + 1,
        revoked: false,
        revoked_at: None,
    }
}

pub fn wallet_credential(identity_id: Uuid) -> WalletCredential {
    WalletCredential {
        identity_id,
        wallet_type: WalletType::Ethereum,
        wallet_address: WALLET.to_string(),
        public_key: None,
        chain: "ethereum".to_string(),
        created_at: NOW,
        last_used_at: NOW + 2,
        revoked: false,
        revoked_at: None,
    }
}

pub fn auth_link(identity_id: Uuid) -> AuthLinkRecord {
    AuthLinkRecord {
        identity_id,
        method_type: AuthMethodType::Email,
        method_id: EMAIL.to_string(),
        linked_at: NOW,
        is_primary: true,
        verified: false,
        last_used_at: Some(NOW),
    }
}

pub fn opaque_login_state() -> OpaqueLoginState {
    OpaqueLoginState {
        server_login_bytes: vec![0x6B; 320],
        email: EMAIL.to_string(),
        created_at: NOW,
        credential_fingerprint: Some([0x3C; 32]),
        client_bucket: "2001:db8:1:2::/64".to_string(),
    }
}
