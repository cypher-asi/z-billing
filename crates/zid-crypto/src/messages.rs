//! Canonical binary messages that identity and machine keys sign.
//!
//! Every message starts with a version byte. Variable-length keys are written
//! with a 4-byte big-endian length prefix so that no two field layouts can
//! produce the same bytes. Each message is signed under its own
//! [`SignaturePurpose`](crate::SignaturePurpose), so a signature over one kind
//! of message never verifies as another.

use uuid::Uuid;

const MESSAGE_VERSION: u8 = 0x01;

fn push_blob(message: &mut Vec<u8>, blob: &[u8]) {
    // Keys and public keys are a few KiB at most, far below u32::MAX.
    let len = u32::try_from(blob.len()).unwrap_or(u32::MAX);
    message.extend_from_slice(&len.to_be_bytes());
    message.extend_from_slice(blob);
}

/// Identity creation: the new identity key authorizes the first machine.
///
/// `version || identity_id || len || identity_verifying_key || machine_id ||
/// len || machine_public_key || created_at`
pub fn canonicalize_identity_creation_message(
    identity_id: &Uuid,
    identity_verifying_key: &[u8],
    first_machine_id: &Uuid,
    machine_public_key: &[u8],
    created_at: u64,
) -> Vec<u8> {
    let mut message = Vec::with_capacity(
        1 + 16 + 4 + identity_verifying_key.len() + 16 + 4 + machine_public_key.len() + 8,
    );
    message.push(MESSAGE_VERSION);
    message.extend_from_slice(identity_id.as_bytes());
    push_blob(&mut message, identity_verifying_key);
    message.extend_from_slice(first_machine_id.as_bytes());
    push_blob(&mut message, machine_public_key);
    message.extend_from_slice(&created_at.to_be_bytes());
    message
}

/// Machine enrollment: the identity key authorizes a new machine.
///
/// `version || machine_id || namespace_id || len || machine_public_key ||
/// capabilities || created_at`
pub fn canonicalize_enrollment_message(
    machine_id: &Uuid,
    namespace_id: &Uuid,
    machine_public_key: &[u8],
    capabilities: u32,
    created_at: u64,
) -> Vec<u8> {
    let mut message = Vec::with_capacity(1 + 16 + 16 + 4 + machine_public_key.len() + 4 + 8);
    message.push(MESSAGE_VERSION);
    message.extend_from_slice(machine_id.as_bytes());
    message.extend_from_slice(namespace_id.as_bytes());
    push_blob(&mut message, machine_public_key);
    message.extend_from_slice(&capabilities.to_be_bytes());
    message.extend_from_slice(&created_at.to_be_bytes());
    message
}

/// Tier upgrade: the current identity key authorizes its self-sovereign successor.
///
/// `version || identity_id || len || new_identity_verifying_key || neural_key_commitment`
pub fn canonicalize_upgrade_message(
    identity_id: &Uuid,
    new_identity_verifying_key: &[u8],
    neural_key_commitment: &[u8; 32],
) -> Vec<u8> {
    let mut message = Vec::with_capacity(1 + 16 + 4 + new_identity_verifying_key.len() + 32);
    message.push(MESSAGE_VERSION);
    message.extend_from_slice(identity_id.as_bytes());
    push_blob(&mut message, new_identity_verifying_key);
    message.extend_from_slice(neural_key_commitment);
    message
}

/// Identity recovery: the identity key authorizes a new machine for itself.
///
/// Recovery needs no session, so the identity signature is the only proof.
/// The timestamp bounds how long the request is accepted and the random nonce
/// lets the server refuse a second use of the same signed request.
///
/// `version || identity_id || machine_id || len || machine_public_key ||
/// capabilities || timestamp || nonce`
pub fn canonicalize_recovery_message(
    identity_id: &Uuid,
    machine_id: &Uuid,
    machine_public_key: &[u8],
    capabilities: u32,
    timestamp: u64,
    nonce: &[u8; 32],
) -> Vec<u8> {
    let mut message = Vec::with_capacity(1 + 16 + 16 + 4 + machine_public_key.len() + 4 + 8 + 32);
    message.push(MESSAGE_VERSION);
    message.extend_from_slice(identity_id.as_bytes());
    message.extend_from_slice(machine_id.as_bytes());
    push_blob(&mut message, machine_public_key);
    message.extend_from_slice(&capabilities.to_be_bytes());
    message.extend_from_slice(&timestamp.to_be_bytes());
    message.extend_from_slice(nonce);
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_message_has_expected_layout() {
        let (identity_id, machine_id) = (Uuid::new_v4(), Uuid::new_v4());
        let message = canonicalize_recovery_message(
            &identity_id,
            &machine_id,
            &[5u8; 12],
            0x07,
            11,
            &[6; 32],
        );
        assert_eq!(message.len(), 1 + 16 + 16 + 4 + 12 + 4 + 8 + 32);
        assert_eq!(&message[1..17], identity_id.as_bytes());
        assert_eq!(&message[message.len() - 32..], &[6u8; 32]);
        assert_eq!(
            &message[message.len() - 40..message.len() - 32],
            &11u64.to_be_bytes()
        );
    }

    #[test]
    fn recovery_message_depends_on_the_nonce() {
        let (identity_id, machine_id) = (Uuid::new_v4(), Uuid::new_v4());
        let a =
            canonicalize_recovery_message(&identity_id, &machine_id, &[5u8; 12], 1, 2, &[0; 32]);
        let b =
            canonicalize_recovery_message(&identity_id, &machine_id, &[5u8; 12], 1, 2, &[1; 32]);
        assert_ne!(a, b);
    }

    #[test]
    fn identity_creation_message_has_expected_layout() {
        let (identity_id, machine_id) = (Uuid::new_v4(), Uuid::new_v4());
        let message = canonicalize_identity_creation_message(
            &identity_id,
            &[1u8; 10],
            &machine_id,
            &[2u8; 20],
            7,
        );
        assert_eq!(message.len(), 1 + 16 + 4 + 10 + 16 + 4 + 20 + 8);
        assert_eq!(message[0], MESSAGE_VERSION);
        assert_eq!(&message[17..21], &10u32.to_be_bytes());
        assert_eq!(&message[message.len() - 8..], &7u64.to_be_bytes());
    }

    #[test]
    fn length_prefixes_keep_field_boundaries_unambiguous() {
        let (identity_id, machine_id) = (Uuid::new_v4(), Uuid::new_v4());
        let a = canonicalize_identity_creation_message(
            &identity_id,
            &[1u8; 10],
            &machine_id,
            &[2u8; 20],
            7,
        );
        let b = canonicalize_identity_creation_message(
            &identity_id,
            &[1u8; 11],
            &machine_id,
            &[2u8; 19],
            7,
        );
        assert_ne!(a, b);
    }

    #[test]
    fn enrollment_message_is_deterministic() {
        let (machine_id, namespace_id) = (Uuid::new_v4(), Uuid::new_v4());
        let a = canonicalize_enrollment_message(&machine_id, &namespace_id, &[3u8; 8], 0x07, 9);
        let b = canonicalize_enrollment_message(&machine_id, &namespace_id, &[3u8; 8], 0x07, 9);
        assert_eq!(a, b);
        assert_eq!(a.len(), 1 + 16 + 16 + 4 + 8 + 4 + 8);
    }

    #[test]
    fn upgrade_message_has_expected_layout() {
        let identity_id = Uuid::new_v4();
        let message = canonicalize_upgrade_message(&identity_id, &[4u8; 8], &[9u8; 32]);
        assert_eq!(message.len(), 1 + 16 + 4 + 8 + 32);
        assert_eq!(&message[message.len() - 32..], &[9u8; 32]);
    }
}
