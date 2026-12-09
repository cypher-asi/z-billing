//! The identity-status gate every sign-in path goes through.
//!
//! Only an active identity may sign in. A frozen one is refused with
//! [`AuthMethodsError::IdentityFrozen`] (clients show the unfreeze flow), a
//! disabled or deleted one with [`AuthMethodsError::IdentityNotActive`]. The
//! status is also handed to the policy engine, whose "not active, deny" rule
//! is the second line of defence.

use crate::errors::{AuthMethodsError, Result};
use zid_identity_core::{Identity, IdentityStatus};

/// Refuse an identity that may not sign in.
pub(crate) fn ensure_can_sign_in(identity: &Identity) -> Result<()> {
    match identity.status {
        IdentityStatus::Active => Ok(()),
        IdentityStatus::Frozen => Err(AuthMethodsError::IdentityFrozen {
            identity_id: identity.identity_id,
            reason: identity.frozen_reason.clone(),
        }),
        status => Err(AuthMethodsError::IdentityNotActive {
            identity_id: identity.identity_id,
            status,
        }),
    }
}

/// The identity's status as the policy engine sees it.
pub(crate) fn policy_status(identity: &Identity) -> Option<zid_policy::IdentityStatus> {
    Some(identity.status.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn identity(status: IdentityStatus) -> Identity {
        Identity {
            identity_id: Uuid::new_v4(),
            identity_signing_public_key: vec![0; 32],
            status,
            tier: zid_identity_core::IdentityTier::Managed,
            neural_key_commitment: None,
            created_at: 0,
            updated_at: 0,
            frozen_at: None,
            frozen_reason: Some("user_requested".to_string()),
        }
    }

    #[test]
    fn only_active_identities_may_sign_in() {
        assert!(ensure_can_sign_in(&identity(IdentityStatus::Active)).is_ok());
        assert!(matches!(
            ensure_can_sign_in(&identity(IdentityStatus::Frozen)),
            Err(AuthMethodsError::IdentityFrozen { .. })
        ));
        for status in [IdentityStatus::Disabled, IdentityStatus::Deleted] {
            assert!(matches!(
                ensure_can_sign_in(&identity(status)),
                Err(AuthMethodsError::IdentityNotActive { status: s, .. }) if s == status
            ));
        }
    }

    #[test]
    fn policy_sees_the_real_status() {
        assert_eq!(
            policy_status(&identity(IdentityStatus::Disabled)),
            Some(zid_policy::IdentityStatus::Disabled)
        );
    }
}
