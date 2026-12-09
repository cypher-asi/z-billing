use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;

/// API error response
#[derive(Debug, Serialize)]
pub struct ErrorResponse {
    pub error: ErrorDetails,
}

#[derive(Debug, Serialize)]
pub struct ErrorDetails {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// Application error type
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Invalid request: {0}")]
    InvalidRequest(String),

    #[error("Unauthorized")]
    Unauthorized,

    /// Forbidden access
    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    /// Rate limit exceeded
    #[allow(dead_code)] // Used by future rate limit enforcement.
    #[error("Rate limited")]
    RateLimited,

    #[error("Identity frozen")]
    IdentityFrozen,

    #[error("Machine revoked")]
    MachineRevoked,

    /// Challenge or wallet nonce has expired
    #[error("Challenge expired")]
    ChallengeExpired,

    #[error("Invalid signature")]
    InvalidSignature,

    /// The identity's sign-up email must be verified first
    #[error("Email not verified")]
    EmailNotVerified,

    /// The operation needs a sign-in at most `max_age_secs` old
    #[error("Re-authentication required")]
    ReauthRequired { max_age_secs: u64 },

    /// The identity is already self-sovereign
    #[error("Already self-sovereign")]
    AlreadySelfSovereign,

    /// Email verification or password-reset token is unknown, expired or used
    #[error("Invalid or expired token")]
    InvalidToken,

    #[error("Internal server error")]
    Internal(#[from] anyhow::Error),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message, details) = match self {
            ApiError::InvalidRequest(msg) => {
                (StatusCode::BAD_REQUEST, "INVALID_REQUEST", msg, None)
            }
            ApiError::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
                "Missing or invalid credentials".to_string(),
                None,
            ),
            ApiError::Forbidden(msg) => (StatusCode::FORBIDDEN, "FORBIDDEN", msg, None),
            ApiError::EmailNotVerified => (
                StatusCode::FORBIDDEN,
                "EMAIL_NOT_VERIFIED",
                "Verify your email address first".to_string(),
                None,
            ),
            ApiError::ReauthRequired { max_age_secs } => (
                StatusCode::UNAUTHORIZED,
                "REAUTH_REQUIRED",
                format!("Sign in again: this needs a sign-in from the last {max_age_secs} seconds"),
                Some(serde_json::json!({ "max_age_seconds": max_age_secs })),
            ),
            ApiError::AlreadySelfSovereign => (
                StatusCode::CONFLICT,
                "ALREADY_SELF_SOVEREIGN",
                "This identity is already self-custody".to_string(),
                None,
            ),
            ApiError::InvalidToken => (
                StatusCode::BAD_REQUEST,
                "INVALID_TOKEN",
                "This link is invalid, expired or already used".to_string(),
                None,
            ),
            ApiError::NotFound(msg) => (StatusCode::NOT_FOUND, "NOT_FOUND", msg, None),
            ApiError::Conflict(msg) => (StatusCode::CONFLICT, "CONFLICT", msg, None),
            ApiError::RateLimited => (
                StatusCode::TOO_MANY_REQUESTS,
                "RATE_LIMITED",
                "Too many requests".to_string(),
                None,
            ),
            ApiError::IdentityFrozen => (
                StatusCode::FORBIDDEN,
                "IDENTITY_FROZEN",
                "Identity is frozen. Contact support to unfreeze.".to_string(),
                None,
            ),
            ApiError::MachineRevoked => (
                StatusCode::FORBIDDEN,
                "MACHINE_REVOKED",
                "Machine key has been revoked".to_string(),
                None,
            ),
            ApiError::ChallengeExpired => (
                StatusCode::BAD_REQUEST,
                "CHALLENGE_EXPIRED",
                "Challenge has expired".to_string(),
                None,
            ),
            ApiError::InvalidSignature => (
                StatusCode::BAD_REQUEST,
                "INVALID_SIGNATURE",
                "Cryptographic signature is invalid".to_string(),
                None,
            ),
            ApiError::Internal(err) => {
                tracing::error!("Internal error: {:?}", err);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "An internal error occurred".to_string(),
                    None,
                )
            }
        };

        let body = Json(ErrorResponse {
            error: ErrorDetails {
                code: code.to_string(),
                message,
                details,
            },
        });

        (status, body).into_response()
    }
}

/// Trait extension for concise error mapping in API handlers.
///
/// Instead of `.map_err(|e| map_service_error(anyhow::anyhow!(e)))?`
/// you can use `.map_svc_err()?`
pub trait MapServiceErr<T> {
    fn map_svc_err(self) -> Result<T, ApiError>;
}

impl<T, E: std::error::Error + Send + Sync + 'static> MapServiceErr<T> for Result<T, E> {
    fn map_svc_err(self) -> Result<T, ApiError> {
        self.map_err(|e| map_service_error(anyhow::anyhow!(e)))
    }
}

/// Helper to convert service errors to API errors
pub fn map_service_error(error: anyhow::Error) -> ApiError {
    // Try to downcast to specific error types first
    if let Some(auth_err) = error.downcast_ref::<zid_methods::AuthMethodsError>() {
        match auth_err {
            zid_methods::AuthMethodsError::MachineIdRequired {
                hint,
                available_machines,
            } => {
                return ApiError::InvalidRequest(format!(
                    "{} Available machines: {}",
                    hint,
                    available_machines.len()
                ));
            }
            zid_methods::AuthMethodsError::InvalidCredentials => {
                // Invalid credentials (wrong email/password) - return 401 Unauthorized
                return ApiError::Unauthorized;
            }
            zid_methods::AuthMethodsError::IdentityFrozen { .. } => {
                return ApiError::IdentityFrozen;
            }
            zid_methods::AuthMethodsError::MachineRevoked(_) => {
                return ApiError::MachineRevoked;
            }
            zid_methods::AuthMethodsError::OAuthStateInvalid
            | zid_methods::AuthMethodsError::OAuthStateNotFound
            | zid_methods::AuthMethodsError::OAuthStateAlreadyUsed => {
                return ApiError::InvalidRequest(
                    "OAuth state is invalid, expired or already used; start again".to_string(),
                );
            }
            zid_methods::AuthMethodsError::OAuthProviderNotConfigured(_) => {
                return ApiError::InvalidRequest(auth_err.to_string());
            }
            zid_methods::AuthMethodsError::OAuthAccountLinkedElsewhere => {
                return ApiError::Conflict(auth_err.to_string());
            }
            zid_methods::AuthMethodsError::OAuthLinkRevoked => {
                return ApiError::Forbidden(auth_err.to_string());
            }
            zid_methods::AuthMethodsError::PolicyDenied(reason) => {
                return policy_refusal(reason);
            }
            _ => {} // Fall through to string matching for other errors
        }
        if let Some(api_err) = map_wallet_error(auth_err)
            .or_else(|| map_email_error(auth_err))
            .or_else(|| map_credential_error(auth_err))
        {
            return api_err;
        }
    }

    if let Some(core_err) = error.downcast_ref::<zid_identity_core::IdentityCoreError>() {
        if let Some(api_err) = map_identity_core_error(core_err) {
            return api_err;
        }
    }

    let error_str = error.to_string();

    if error_str.contains("not found") || error_str.contains("not linked") {
        ApiError::NotFound(error_str)
    } else if error_str.contains("already exists") || error_str.contains("already linked") {
        ApiError::Conflict(error_str)
    } else if error_str.contains("frozen") {
        ApiError::IdentityFrozen
    } else if error_str.contains("revoked") {
        ApiError::MachineRevoked
    } else if error_str.contains("signature") {
        ApiError::InvalidSignature
    } else if error_str.contains("Invalid credentials") {
        // Fallback for InvalidCredentials as string
        ApiError::Unauthorized
    } else if error_str.contains("Password")
        || error_str.contains("password")
        || error_str.contains("Email")
        || error_str.contains("email")
        || error_str.contains("already registered")
    {
        // Password/email validation errors should be 400 Bad Request
        ApiError::InvalidRequest(error_str)
    } else if error_str.contains("Machine ID required") {
        // Machine ID required errors should be 400 Bad Request
        ApiError::InvalidRequest(error_str)
    } else if error_str.contains("Refresh token reuse") {
        // Refresh token reuse is a security violation - return 403 Forbidden
        ApiError::Forbidden(
            "Refresh token reuse detected. All tokens in this family have been revoked."
                .to_string(),
        )
    } else {
        ApiError::Internal(error)
    }
}

/// Wallet proof errors: a bad or replayed message is the client's fault, a
/// wrong signer is an invalid signature (without echoing the recovered
/// address).
fn map_wallet_error(error: &zid_methods::AuthMethodsError) -> Option<ApiError> {
    use zid_methods::AuthMethodsError as E;
    match error {
        E::WalletMessageInvalid(_) | E::WalletNonceInvalid => {
            Some(ApiError::InvalidRequest(error.to_string()))
        }
        E::WalletNonceExpired => Some(ApiError::ChallengeExpired),
        E::WalletSignatureInvalid(_) | E::WalletAddressMismatch { .. } => {
            Some(ApiError::InvalidSignature)
        }
        E::WalletCredentialRevoked => Some(ApiError::Forbidden(error.to_string())),
        _ => None,
    }
}

/// Email account errors (verification, reset, sign-up claims).
fn map_email_error(error: &zid_methods::AuthMethodsError) -> Option<ApiError> {
    use zid_methods::AuthMethodsError as E;
    match error {
        E::EmailUnavailable => Some(ApiError::Conflict(
            "This email address cannot be used".to_string(),
        )),
        E::InvalidEmailToken => Some(ApiError::InvalidToken),
        E::EmailNotVerified => Some(ApiError::EmailNotVerified),
        _ => None,
    }
}

/// Listing, removing and choosing sign-in methods.
fn map_credential_error(error: &zid_methods::AuthMethodsError) -> Option<ApiError> {
    use zid_methods::AuthMethodsError as E;
    match error {
        E::SignInMethodNotFound { .. } => Some(ApiError::NotFound(error.to_string())),
        E::LastSignInMethod | E::CredentialChangeInProgress => {
            Some(ApiError::Conflict(error.to_string()))
        }
        _ => None,
    }
}

/// Identity core errors that the string matching below would misclassify.
fn map_identity_core_error(error: &zid_identity_core::IdentityCoreError) -> Option<ApiError> {
    use zid_identity_core::IdentityCoreError as E;
    match error {
        E::InvalidAuthorizationSignature => Some(ApiError::InvalidSignature),
        E::RecoveryRequestExpired => Some(ApiError::InvalidRequest(
            "Recovery request timestamp is outside the accepted window".to_string(),
        )),
        E::RecoveryRequestReplayed => Some(ApiError::Conflict(
            "Recovery request was already used".to_string(),
        )),
        E::SelfSovereignRequired(_) | E::InvalidUpgradeRequest(_) | E::InvalidMachinePublicKey => {
            Some(ApiError::InvalidRequest(error.to_string()))
        }
        E::AlreadySelfSovereign(_) => Some(ApiError::AlreadySelfSovereign),
        E::ReauthenticationRequired { max_age_secs } => Some(ApiError::ReauthRequired {
            max_age_secs: *max_age_secs,
        }),
        E::PolicyDenied(reason) => Some(policy_refusal(reason)),
        E::IdentityNotActive { .. }
        | E::NotNamespaceMember { .. }
        | E::InsufficientPermissions { .. } => Some(ApiError::Forbidden(error.to_string())),
        _ => None,
    }
}

/// A policy refusal is always the caller's error (403), never a 500. Frozen
/// identities and revoked machines keep their own codes so clients can tell
/// them apart; the reasons come from `zid_policy::PolicyEvaluator`.
fn policy_refusal(reason: &str) -> ApiError {
    if reason.contains("frozen") {
        ApiError::IdentityFrozen
    } else if reason.contains("revoked") {
        ApiError::MachineRevoked
    } else {
        ApiError::Forbidden(format!("Policy denied: {reason}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zid_identity_core::{IdentityCoreError, NamespaceRole};

    /// A policy refusal answers 403 with a code that says why, never 500.
    #[test]
    fn policy_refusals_are_forbidden() {
        let cases = [
            (
                "Insufficient machine capabilities: missing SIGN",
                "FORBIDDEN",
            ),
            ("Machine key has been revoked", "MACHINE_REVOKED"),
            ("Identity is frozen", "IDENTITY_FROZEN"),
        ];
        for (reason, code) in cases {
            let core = IdentityCoreError::PolicyDenied(reason.to_string());
            let methods = zid_methods::AuthMethodsError::PolicyDenied(reason.to_string());
            for error in [anyhow::Error::new(core), anyhow::Error::new(methods)] {
                let api_error = map_service_error(error);
                assert_eq!(api_error_code(&api_error), code, "{reason}");
                let status = api_error.into_response().status();
                assert_eq!(status, StatusCode::FORBIDDEN, "{reason}");
            }
        }
    }

    fn api_error_code(error: &ApiError) -> &'static str {
        match error {
            ApiError::Forbidden(_) => "FORBIDDEN",
            ApiError::MachineRevoked => "MACHINE_REVOKED",
            ApiError::IdentityFrozen => "IDENTITY_FROZEN",
            _ => "OTHER",
        }
    }

    #[test]
    fn upgrade_refusals_have_their_own_codes() {
        let map = |error: IdentityCoreError| map_service_error(anyhow::Error::new(error));
        let stale = map(IdentityCoreError::ReauthenticationRequired { max_age_secs: 300 });
        assert!(matches!(
            stale,
            ApiError::ReauthRequired { max_age_secs: 300 }
        ));
        assert_eq!(stale.into_response().status(), StatusCode::UNAUTHORIZED);
        let done = map(IdentityCoreError::AlreadySelfSovereign(uuid::Uuid::nil()));
        assert_eq!(done.into_response().status(), StatusCode::CONFLICT);
        let bad = map(IdentityCoreError::InvalidUpgradeRequest("x".into()));
        assert!(matches!(bad, ApiError::InvalidRequest(_)));
        let key = map(IdentityCoreError::InvalidMachinePublicKey);
        assert!(matches!(key, ApiError::InvalidRequest(_)));
    }

    /// Revoking another identity's machine must look like an unknown machine.
    #[test]
    fn machine_not_found_is_not_found() {
        let error = anyhow::Error::new(IdentityCoreError::MachineNotFound(uuid::Uuid::nil()));
        assert!(matches!(map_service_error(error), ApiError::NotFound(_)));
    }

    #[test]
    fn email_account_errors_map_to_client_errors() {
        use zid_methods::AuthMethodsError as E;
        let map = |error: E| map_service_error(anyhow::Error::new(error));
        assert!(matches!(map(E::EmailUnavailable), ApiError::Conflict(_)));
        assert!(matches!(map(E::InvalidEmailToken), ApiError::InvalidToken));
        assert!(matches!(
            map(E::EmailNotVerified),
            ApiError::EmailNotVerified
        ));
        let status = |e: ApiError| e.into_response().status();
        assert_eq!(status(ApiError::EmailNotVerified), StatusCode::FORBIDDEN);
        assert_eq!(status(ApiError::InvalidToken), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn credential_errors_map_to_client_errors() {
        use zid_methods::AuthMethodsError as E;
        let map = |error: E| map_service_error(anyhow::Error::new(error));
        let missing = E::SignInMethodNotFound {
            credential_type: "oauth".into(),
            identifier: "epic".into(),
        };
        assert!(matches!(map(missing), ApiError::NotFound(_)));
        assert!(matches!(map(E::LastSignInMethod), ApiError::Conflict(_)));
        assert!(matches!(
            map(E::CredentialChangeInProgress),
            ApiError::Conflict(_)
        ));
    }

    #[test]
    fn wallet_errors_map_to_client_errors() {
        use zid_methods::AuthMethodsError as E;
        let map = |error: E| map_service_error(anyhow::Error::new(error));
        assert!(matches!(
            map(E::WalletMessageInvalid("domain".into())),
            ApiError::InvalidRequest(_)
        ));
        assert!(matches!(
            map(E::WalletNonceInvalid),
            ApiError::InvalidRequest(_)
        ));
        assert!(matches!(
            map(E::WalletNonceExpired),
            ApiError::ChallengeExpired
        ));
        let mismatch = E::WalletAddressMismatch {
            expected: "0xa".into(),
            recovered: "0xb".into(),
        };
        assert!(matches!(map(mismatch), ApiError::InvalidSignature));
    }

    #[test]
    fn insufficient_namespace_permissions_are_forbidden() {
        let error = anyhow::Error::new(IdentityCoreError::InsufficientPermissions {
            role: NamespaceRole::Member,
            action: "add members".to_string(),
        });
        assert!(matches!(map_service_error(error), ApiError::Forbidden(_)));
    }

    #[test]
    fn oauth_errors_are_client_errors() {
        use zid_methods::AuthMethodsError as E;
        let status = |error: E| {
            map_service_error(anyhow::Error::new(error))
                .into_response()
                .status()
        };
        let cases = [
            (
                E::OAuthProviderNotConfigured("epic_games".into()),
                StatusCode::BAD_REQUEST,
            ),
            (E::OAuthStateInvalid, StatusCode::BAD_REQUEST),
            (E::OAuthAccountLinkedElsewhere, StatusCode::CONFLICT),
            (E::OAuthLinkRevoked, StatusCode::FORBIDDEN),
        ];
        for (error, expected) in cases {
            let label = error.to_string();
            assert_eq!(status(error), expected, "{label}");
        }
    }

    #[test]
    fn unconfigured_provider_message_names_the_provider() {
        let error = zid_methods::AuthMethodsError::OAuthProviderNotConfigured("x".into());
        match map_service_error(anyhow::Error::new(error)) {
            ApiError::InvalidRequest(message) => {
                assert_eq!(message, "OAuth provider x is not configured")
            }
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
    }
}
