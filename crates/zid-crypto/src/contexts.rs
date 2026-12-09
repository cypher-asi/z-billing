//! Signing and verification with zid keys, bound to a purpose.
//!
//! Every zid signature is made under a [`SigningContext`] that names the role
//! of the key (identity or machine) and the purpose of the signature. zauth's
//! purposes are listed in [`SignaturePurpose`]; each has a fixed role, so a
//! machine signature never verifies as an identity signature and a signature
//! made for one purpose never verifies for another. Signatures travel as
//! [`Signature::to_bytes`] (algorithm tag + ML-DSA-87 signature).

use zid::{
    IdentitySigningKey, IdentityVerifyingKey, MachineKeyPair, MachinePublicKey, Signature,
    SigningContext, SigningRole,
};

use crate::errors::*;

/// What a zauth signature authorizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignaturePurpose {
    /// Identity key authorizes its own creation and first machine.
    IdentityCreation,
    /// Identity key authorizes a new machine.
    MachineEnrollment,
    /// Identity key authorizes its self-sovereign successor key.
    IdentityUpgrade,
    /// Identity key authorizes its replacement in a Neural Key rotation.
    IdentityRotation,
    /// Identity key authorizes recovery onto a new machine, without a session.
    IdentityRecovery,
    /// Machine key answers a login challenge.
    MachineChallenge,
    /// Machine key approves a Neural Key rotation.
    RotationApproval,
    /// Machine key approves freezing its identity.
    FreezeApproval,
    /// Machine key approves unfreezing its identity.
    UnfreezeApproval,
}

impl SignaturePurpose {
    /// The role of the key that makes this kind of signature.
    pub fn role(self) -> SigningRole {
        match self {
            Self::IdentityCreation
            | Self::MachineEnrollment
            | Self::IdentityUpgrade
            | Self::IdentityRotation
            | Self::IdentityRecovery => SigningRole::Identity,
            Self::MachineChallenge
            | Self::RotationApproval
            | Self::FreezeApproval
            | Self::UnfreezeApproval => SigningRole::Machine,
        }
    }

    /// The purpose string inside the signing context.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IdentityCreation => "zauth-identity-creation",
            Self::MachineEnrollment => "zauth-machine-enrollment",
            Self::IdentityUpgrade => "zauth-identity-upgrade",
            Self::IdentityRotation => "zauth-identity-rotation",
            Self::IdentityRecovery => "zauth-identity-recovery",
            Self::MachineChallenge => "zauth-machine-challenge",
            Self::RotationApproval => "zauth-rotation-approval",
            Self::FreezeApproval => "zauth-freeze-approval",
            Self::UnfreezeApproval => "zauth-unfreeze-approval",
        }
    }

    fn context(self) -> Result<SigningContext> {
        SigningContext::new(self.role(), self.as_str())
            .map_err(|e| CryptoError::SigningFailed(format!("signing context: {e}")))
    }
}

/// Sign `message` with an identity key; returns the encoded signature.
pub fn sign_as_identity(
    key: &IdentitySigningKey,
    purpose: SignaturePurpose,
    message: &[u8],
) -> Result<Vec<u8>> {
    let signature = key
        .sign(&purpose.context()?, message)
        .map_err(|e| signing_error(purpose, e))?;
    Ok(signature.to_bytes())
}

/// Sign `message` with a machine key; returns the encoded signature.
///
/// The machine needs the `SIGN` capability.
pub fn sign_as_machine(
    key: &MachineKeyPair,
    purpose: SignaturePurpose,
    message: &[u8],
) -> Result<Vec<u8>> {
    let signature = key
        .sign(&purpose.context()?, message)
        .map_err(|e| signing_error(purpose, e))?;
    Ok(signature.to_bytes())
}

/// Map a zid signing error into this crate's error.
///
/// zid signs hedged (fresh OS randomness in every signature) and, since
/// 0.7.1, reports a failing OS generator as `RandomnessUnavailable` rather
/// than a generic signing failure. That is an environment fault, not a key
/// or input fault, so it keeps its own kind here.
fn signing_error(purpose: SignaturePurpose, error: zid::CryptoError) -> CryptoError {
    match error {
        zid::CryptoError::RandomnessUnavailable(detail) => {
            CryptoError::RandomGenerationFailed(format!("{}: {detail}", purpose.as_str()))
        }
        other => CryptoError::SigningFailed(format!("{}: {other}", purpose.as_str())),
    }
}

/// Verify an identity signature against an encoded identity verifying key.
pub fn verify_identity_signature(
    verifying_key: &[u8],
    purpose: SignaturePurpose,
    message: &[u8],
    signature: &[u8],
) -> Result<()> {
    let key = IdentityVerifyingKey::from_bytes(verifying_key)
        .map_err(|e| CryptoError::InvalidInput(format!("identity verifying key: {e}")))?;
    let signature = decode_signature(signature)?;
    key.verify(&purpose.context()?, message, &signature)
        .map_err(|_| CryptoError::SignatureVerificationFailed)
}

/// Verify a machine signature against an encoded machine public key.
pub fn verify_machine_signature(
    public_key: &[u8],
    purpose: SignaturePurpose,
    message: &[u8],
    signature: &[u8],
) -> Result<()> {
    let key = decode_machine_public_key(public_key)?;
    let signature = decode_signature(signature)?;
    key.verify(&purpose.context()?, message, &signature)
        .map_err(|_| CryptoError::SignatureVerificationFailed)
}

/// Decode an encoded machine public key strictly.
pub fn decode_machine_public_key(public_key: &[u8]) -> Result<MachinePublicKey> {
    MachinePublicKey::from_bytes(public_key)
        .map_err(|e| CryptoError::InvalidInput(format!("machine public key: {e}")))
}

fn decode_signature(signature: &[u8]) -> Result<Signature> {
    Signature::from_bytes(signature).map_err(|_| CryptoError::InvalidSignature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zid::{IdentityId, MachineId, MachineKeyCapabilities, NeuralKey};

    fn identity_key() -> IdentitySigningKey {
        zid::derive_identity_signing_key(
            &NeuralKey::from_bytes(&[7u8; 32]),
            IdentityId::new([1; 16]),
        )
        .unwrap()
    }

    fn machine_key(capabilities: MachineKeyCapabilities) -> MachineKeyPair {
        let nk = NeuralKey::from_bytes(&[8u8; 32]);
        zid::derive_machine_keypair(
            &nk,
            IdentityId::new([1; 16]),
            MachineId::new([2; 16]),
            0,
            capabilities,
        )
        .unwrap()
    }

    #[test]
    fn identity_signature_verifies_for_its_purpose_only() {
        let key = identity_key();
        let vk = key.verifying_key().to_bytes();
        let sig = sign_as_identity(&key, SignaturePurpose::MachineEnrollment, b"msg").unwrap();

        assert!(
            verify_identity_signature(&vk, SignaturePurpose::MachineEnrollment, b"msg", &sig)
                .is_ok()
        );
        assert!(
            verify_identity_signature(&vk, SignaturePurpose::IdentityCreation, b"msg", &sig)
                .is_err()
        );
        assert!(verify_identity_signature(
            &vk,
            SignaturePurpose::MachineEnrollment,
            b"other",
            &sig
        )
        .is_err());
    }

    #[test]
    fn machine_signature_verifies_against_encoded_public_key() {
        let key = machine_key(MachineKeyCapabilities::FULL_DEVICE);
        let pk = key.public_key().to_bytes();
        let sig = sign_as_machine(&key, SignaturePurpose::MachineChallenge, b"challenge").unwrap();

        assert!(verify_machine_signature(
            &pk,
            SignaturePurpose::MachineChallenge,
            b"challenge",
            &sig
        )
        .is_ok());
        assert!(verify_machine_signature(
            &pk,
            SignaturePurpose::RotationApproval,
            b"challenge",
            &sig
        )
        .is_err());
    }

    #[test]
    fn identity_purpose_cannot_be_used_with_a_machine_key() {
        let key = machine_key(MachineKeyCapabilities::FULL_DEVICE);
        assert!(sign_as_machine(&key, SignaturePurpose::IdentityCreation, b"msg").is_err());
    }

    #[test]
    fn machine_without_sign_capability_cannot_sign() {
        let key = machine_key(MachineKeyCapabilities::AUTHENTICATE);
        assert!(sign_as_machine(&key, SignaturePurpose::MachineChallenge, b"msg").is_err());
    }

    #[test]
    fn malformed_signature_is_rejected() {
        let key = identity_key();
        let vk = key.verifying_key().to_bytes();
        assert!(verify_identity_signature(
            &vk,
            SignaturePurpose::IdentityCreation,
            b"msg",
            &[0u8; 10]
        )
        .is_err());
    }

    #[test]
    fn failing_os_randomness_while_signing_is_a_randomness_error() {
        let error = signing_error(
            SignaturePurpose::MachineChallenge,
            zid::CryptoError::RandomnessUnavailable("no entropy".into()),
        );
        match error {
            CryptoError::RandomGenerationFailed(detail) => {
                assert_eq!(detail, "zauth-machine-challenge: no entropy");
            }
            other => panic!("expected RandomGenerationFailed, got {other:?}"),
        }
    }

    #[test]
    fn other_zid_signing_errors_stay_signing_failures() {
        let error = signing_error(
            SignaturePurpose::IdentityCreation,
            zid::CryptoError::SigningFailed,
        );
        match error {
            CryptoError::SigningFailed(detail) => {
                assert!(detail.starts_with("zauth-identity-creation: "), "{detail}");
            }
            other => panic!("expected SigningFailed, got {other:?}"),
        }
    }
}
