//! Service errors to API errors, by error type.
//!
//! Every message here is a fixed string: the service error's own text can
//! hold identity, machine or session ids, storage details or policy
//! internals, and stays in the server log (see [`ApiError::Internal`]).
//! A variant not listed answers 500 with a generic message.

use zid_crypto::CryptoError;
use zid_identity_core::{IdentityCoreError, ProfileError};
use zid_methods::AuthMethodsError;
use zid_policy::PolicyError;
use zid_sessions::SessionError;
use zid_storage::StorageError;

use super::ApiError;

const NOT_FOUND: &str = "Resource not found";
const CONFLICT: &str = "The request conflicts with the current state";
const OAUTH_STATE: &str = "OAuth state is invalid, expired or already used; start again";
const OAUTH_UNVERIFIED: &str = "OAuth sign-in could not be verified; start again";
const POLICY_DENIED: &str = "This operation is not allowed by policy";
/// `Retry-After` for limits that do not say when they reset.
const DEFAULT_RETRY_AFTER_SECS: u64 = 60;
const REFRESH_REUSE: &str =
    "Refresh token reuse detected. All tokens in this family have been revoked.";

/// Map a service error to the API error the client sees.
pub fn map_service_error(error: anyhow::Error) -> ApiError {
    classify(&error).unwrap_or(ApiError::Internal(error))
}

fn classify(error: &anyhow::Error) -> Option<ApiError> {
    if let Some(e) = error.downcast_ref::<AuthMethodsError>() {
        return auth_methods(e);
    }
    if let Some(e) = error.downcast_ref::<IdentityCoreError>() {
        return identity_core(e);
    }
    if let Some(e) = error.downcast_ref::<SessionError>() {
        return session(e);
    }
    if let Some(e) = error.downcast_ref::<PolicyError>() {
        return policy(e);
    }
    if let Some(e) = error.downcast_ref::<StorageError>() {
        return storage(e);
    }
    error.downcast_ref::<CryptoError>().and_then(crypto)
}

fn invalid(message: &str) -> Option<ApiError> {
    Some(ApiError::InvalidRequest(message.to_string()))
}

fn not_found(message: &str) -> Option<ApiError> {
    Some(ApiError::NotFound(message.to_string()))
}

fn conflict(message: &str) -> Option<ApiError> {
    Some(ApiError::Conflict(message.to_string()))
}

fn forbidden(message: &str) -> Option<ApiError> {
    Some(ApiError::Forbidden(message.to_string()))
}

fn auth_methods(error: &AuthMethodsError) -> Option<ApiError> {
    use AuthMethodsError as E;
    match error {
        E::IdentityCore(inner) => identity_core(inner),
        E::Storage(inner) => storage(inner),
        E::Policy(inner) => policy(inner),
        E::Crypto(inner) => crypto(inner),
        E::PolicyDenied(reason) => Some(policy_refusal(reason)),
        E::Other(message) => other_message(message),
        _ => auth_flow(error)
            .or_else(|| oauth(error))
            .or_else(|| oidc(error))
            .or_else(|| wallet(error))
            .or_else(|| email_account(error))
            .or_else(|| sign_in_methods(error)),
    }
}

fn auth_flow(error: &AuthMethodsError) -> Option<ApiError> {
    use AuthMethodsError as E;
    match error {
        E::ChallengeNotFound(_) => not_found("Challenge not found or expired"),
        E::ChallengeAlreadyUsed(_) => invalid("Challenge was already used"),
        E::ChallengeExpired => Some(ApiError::ChallengeExpired),
        E::InvalidSignature => Some(ApiError::InvalidSignature),
        E::MachineRevoked(_) => Some(ApiError::MachineRevoked),
        // A machine of another identity looks like an unknown machine.
        E::MachineNotFound(_) | E::MachineNotOwned { .. } => not_found("Machine not found"),
        E::IdentityFrozen { .. } => Some(ApiError::IdentityFrozen),
        E::IdentityNotActive { .. } => forbidden("Identity is not active"),
        E::InvalidCredentials => Some(ApiError::Unauthorized),
        E::MachineIdRequired { .. } => invalid("Machine ID required"),
        E::RateLimitExceeded => Some(ApiError::RateLimited {
            retry_after_secs: DEFAULT_RETRY_AFTER_SECS,
        }),
        E::TooManyLoginAttempts { retry_after_secs } => Some(ApiError::RateLimited {
            retry_after_secs: *retry_after_secs,
        }),
        E::OpaqueLoginStateNotFound(_) => not_found("Login state not found or expired"),
        E::CredentialNotFound => not_found("Credential not found"),
        _ => None,
    }
}

fn oauth(error: &AuthMethodsError) -> Option<ApiError> {
    use AuthMethodsError as E;
    match error {
        E::OAuthStateInvalid | E::OAuthStateNotFound | E::OAuthStateAlreadyUsed => {
            invalid(OAUTH_STATE)
        }
        // The provider name comes from the server's closed list of providers.
        E::OAuthProviderNotConfigured(provider) => Some(ApiError::InvalidRequest(format!(
            "OAuth provider {provider} is not configured"
        ))),
        E::OAuthAccountLinkedElsewhere => {
            conflict("OAuth account already linked to another identity")
        }
        E::OAuthProviderAlreadyLinked => conflict(
            "An account is already linked for this provider; remove it before linking another",
        ),
        E::OAuthLinkRevoked => forbidden("OAuth link has been revoked"),
        E::OAuthNotLinked => not_found("OAuth account not linked to any identity"),
        _ => None,
    }
}

/// ID token checks of an OAuth sign-in: the token or the round trip was bad.
fn oidc(error: &AuthMethodsError) -> Option<ApiError> {
    use AuthMethodsError as E;
    match error {
        E::MissingIdToken
        | E::InvalidJwtSignature(_)
        | E::JwtDecodeError(_)
        | E::NonceMismatch { .. }
        | E::MissingNonce
        | E::InvalidNonce(_)
        | E::IssuerMismatch { .. }
        | E::AudienceMismatch { .. }
        | E::TokenExpired { .. }
        | E::TokenIssuedInFuture { .. }
        | E::KeyNotFound { .. }
        | E::InvalidAlgorithm { .. }
        | E::InvalidBase64(_) => invalid(OAUTH_UNVERIFIED),
        _ => None,
    }
}

/// Wallet proof errors: a bad or replayed message is the client's fault, a
/// wrong signer is an invalid signature (without echoing either address).
fn wallet(error: &AuthMethodsError) -> Option<ApiError> {
    use AuthMethodsError as E;
    match error {
        E::WalletMessageInvalid(_) => invalid("Wallet sign-in message is invalid"),
        E::WalletNonceInvalid => invalid("Wallet nonce is unknown or already used"),
        E::WalletNonceExpired => Some(ApiError::ChallengeExpired),
        E::WalletSignatureInvalid(_) | E::WalletAddressMismatch { .. } => {
            Some(ApiError::InvalidSignature)
        }
        E::WalletCredentialRevoked => forbidden("Wallet credential revoked"),
        E::WalletCredentialNotFound(_) => not_found("Wallet credential not found"),
        _ => None,
    }
}

/// Email account errors (verification, reset, sign-up claims).
fn email_account(error: &AuthMethodsError) -> Option<ApiError> {
    use AuthMethodsError as E;
    match error {
        E::EmailUnavailable => conflict("This email address cannot be used"),
        E::InvalidEmailToken => Some(ApiError::InvalidToken),
        E::SignUpStartedElsewhere => Some(ApiError::SignUpRestartRequired),
        E::EmailNotVerified => Some(ApiError::EmailNotVerified),
        _ => None,
    }
}

/// Listing, removing and choosing sign-in methods.
fn sign_in_methods(error: &AuthMethodsError) -> Option<ApiError> {
    use AuthMethodsError as E;
    match error {
        E::SignInMethodNotFound { .. } => not_found("Sign-in method not found"),
        E::LastSignInMethod => {
            conflict("Cannot remove the last sign-in method; add another one first")
        }
        E::CredentialChangeInProgress => {
            conflict("Another sign-in method change is in progress; try again")
        }
        _ => None,
    }
}

fn identity_core(error: &IdentityCoreError) -> Option<ApiError> {
    use IdentityCoreError as E;
    match error {
        E::Storage(inner) => storage(inner),
        E::Policy(inner) => policy(inner),
        E::Crypto(inner) => crypto(inner),
        E::PolicyDenied(reason) => Some(policy_refusal(reason)),
        E::Profile(inner) => Some(profile(inner)),
        E::Other(message) => other_message(message),
        _ => identity_state(error)
            .or_else(|| ceremony(error))
            .or_else(|| namespace(error)),
    }
}

/// Profile refusals carry fixed messages (field name and limit, never the
/// input), so their text is the answer.
fn profile(error: &ProfileError) -> ApiError {
    match error {
        ProfileError::AvatarTooLarge { .. } => ApiError::PayloadTooLarge(error.to_string()),
        ProfileError::UnsupportedImage => ApiError::UnsupportedMediaType(error.to_string()),
        ProfileError::TooLong { .. }
        | ProfileError::ControlCharacters { .. }
        | ProfileError::EmptyAvatar => ApiError::InvalidRequest(error.to_string()),
    }
}

fn identity_state(error: &IdentityCoreError) -> Option<ApiError> {
    use IdentityCoreError as E;
    match error {
        E::NotFound(_) => not_found("Identity not found"),
        E::IdentityAlreadyExists(_) => conflict("Identity already exists"),
        E::IdentityNotActive { .. } => forbidden("Identity is not active"),
        E::IdentityFrozen(_) | E::AlreadyFrozen(_) => Some(ApiError::IdentityFrozen),
        E::NotFrozen(_) => conflict("Identity is not frozen"),
        E::InvalidMachinePublicKey => invalid("Invalid machine public key"),
        E::SelfSovereignRequired(_) => invalid("This operation requires a self-sovereign identity"),
        E::AlreadySelfSovereign(_) => Some(ApiError::AlreadySelfSovereign),
        E::ReauthenticationRequired { max_age_secs } => Some(ApiError::ReauthRequired {
            max_age_secs: *max_age_secs,
        }),
        E::InvalidUpgradeRequest(_) => {
            invalid("The upgrade machine must be in the personal namespace and have AUTHENTICATE")
        }
        E::MachineAlreadyExists(_) => conflict("Machine already exists"),
        E::MachineNotFound(_) => not_found("Machine not found"),
        E::AlreadyRevoked(_) => conflict("Machine is already revoked"),
        _ => None,
    }
}

fn ceremony(error: &IdentityCoreError) -> Option<ApiError> {
    use IdentityCoreError as E;
    match error {
        E::InvalidAuthorizationSignature | E::InvalidApprovalSignature => {
            Some(ApiError::InvalidSignature)
        }
        E::RecoveryRequestExpired => {
            invalid("Recovery request timestamp is outside the accepted window")
        }
        E::RecoveryRequestReplayed => conflict("Recovery request was already used"),
        E::InsufficientApprovals { .. } => forbidden("Not enough approvals"),
        E::ApprovalExpired => invalid("Approval expired"),
        E::ApprovalNotYetValid => invalid("Approval timestamp is in the future"),
        E::CeremonyReplayed(_) => conflict("Ceremony request was already used"),
        E::InvalidApprovingMachine => forbidden("Approving machine is not valid"),
        E::DuplicateApproval(_) => invalid("Duplicate approval"),
        E::InsufficientMachinesForUnfreeze { .. } | E::NoMachinesForUnfreeze { .. } => {
            invalid("Not enough machines to approve the unfreeze")
        }
        _ => None,
    }
}

fn namespace(error: &IdentityCoreError) -> Option<ApiError> {
    use IdentityCoreError as E;
    match error {
        E::NotNamespaceMember { .. } => forbidden("Not a member of this namespace"),
        E::InsufficientPermissions { .. } => forbidden("Insufficient namespace permissions"),
        E::CannotRemoveOwner => forbidden("The namespace owner cannot be removed"),
        E::NamespaceNotFound(_) => not_found("Namespace not found"),
        E::NamespaceAlreadyExists(_) => conflict("Namespace already exists"),
        E::MemberAlreadyExists { .. } => conflict("Member already exists"),
        E::MemberNotFound { .. } => not_found("Member not found"),
        E::NamespaceHasMembers(_) => conflict("Namespace still has members"),
        E::NamespaceNotActive(_) => conflict("Namespace is not active"),
        E::PersonalNamespace(_) => {
            conflict("A personal namespace cannot be deleted or deactivated")
        }
        E::InviteNotFound { .. } => not_found("Invite not found"),
        E::ConcurrentUpdate { .. } => conflict("The record changed during the update; try again"),
        _ => None,
    }
}

fn session(error: &SessionError) -> Option<ApiError> {
    use SessionError as E;
    match error {
        E::StorageError(inner) => storage(inner),
        E::IdentityCoreError(inner) => identity_core(inner),
        E::CryptoError(inner) => crypto(inner),
        E::SessionNotFound(_) => not_found("Session not found"),
        E::IdentityFrozen => Some(ApiError::IdentityFrozen),
        E::MachineRevoked => Some(ApiError::MachineRevoked),
        E::MachineNotOwned { .. } => not_found("Machine not found"),
        E::IdentityNotActive => forbidden("Identity is not active"),
        E::RefreshTokenReuse { .. } => forbidden(REFRESH_REUSE),
        E::NotServiceClient => forbidden("Not a service client for this audience"),
        E::ServiceIdentity => {
            forbidden("Service identities sign in only with their registered audience")
        }
        E::SessionExpired { .. }
        | E::SessionRevoked { .. }
        | E::TokenExpired
        | E::InvalidToken
        | E::InvalidAlgorithm { .. }
        | E::MissingKeyId
        | E::UnknownKeyId(_)
        | E::KeyRetired { .. }
        | E::RefreshTokenExpired
        | E::RefreshTokenNotFound
        | E::SessionBindingMismatch
        | E::MachineBindingMismatch
        | E::TokenFamilyRevoked
        | E::InvalidAudience
        | E::StaleRevocationEpoch { .. } => Some(ApiError::Unauthorized),
        _ => None,
    }
}

fn policy(error: &PolicyError) -> Option<ApiError> {
    use PolicyError as E;
    match error {
        E::PolicyDenied(reason) => Some(policy_refusal(reason)),
        E::IdentityFrozen(_) => Some(ApiError::IdentityFrozen),
        E::MachineRevoked => Some(ApiError::MachineRevoked),
        E::RateLimitExceeded(_) => Some(ApiError::RateLimited {
            retry_after_secs: DEFAULT_RETRY_AFTER_SECS,
        }),
        E::InsufficientCapabilities(_) => forbidden("Insufficient machine capabilities"),
        E::ApprovalRequired { .. } => forbidden("Approval required"),
        _ => None,
    }
}

fn storage(error: &StorageError) -> Option<ApiError> {
    match error {
        StorageError::NotFound => not_found(NOT_FOUND),
        StorageError::AlreadyExists => conflict(CONFLICT),
        _ => None,
    }
}

fn crypto(error: &CryptoError) -> Option<ApiError> {
    match error {
        CryptoError::InvalidSignature | CryptoError::SignatureVerificationFailed => {
            Some(ApiError::InvalidSignature)
        }
        _ => None,
    }
}

/// A policy refusal is always the caller's error (403), never a 500. Frozen
/// identities and revoked machines keep their own codes so clients can tell
/// them apart: the reason is compared with the exact reasons
/// `zid_policy::PolicyEvaluator` gives, never searched for words.
fn policy_refusal(reason: &str) -> ApiError {
    match reason {
        zid_policy::IDENTITY_FROZEN_REASON => ApiError::IdentityFrozen,
        zid_policy::MACHINE_REVOKED_REASON => ApiError::MachineRevoked,
        _ => ApiError::Forbidden(POLICY_DENIED.to_string()),
    }
}

/// Stopgap for the untyped `Other(String)` variants of the service crates:
/// picks the status from the text, but answers with a fixed message. It
/// never yields `MachineRevoked` or `IdentityFrozen`; those come only from
/// typed variants.
fn other_message(message: &str) -> Option<ApiError> {
    let lower = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    if has(&["not found", "not linked", "does not belong"]) {
        not_found(NOT_FOUND)
    } else if has(&["already", "concurrently"]) {
        conflict(CONFLICT)
    } else if has(&["machine id required"]) {
        invalid("Machine ID required")
    } else if has(&["email", "password"]) {
        invalid("Email address or password does not meet the requirements")
    } else {
        None
    }
}
