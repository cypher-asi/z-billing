use axum::{http::StatusCode, response::IntoResponse};
use uuid::Uuid;
use zid_identity_core::{IdentityCoreError, NamespaceRole};
use zid_methods::AuthMethodsError;
use zid_sessions::SessionError;
use zid_storage::StorageError;

use super::*;

fn map<E: std::error::Error + Send + Sync + 'static>(error: E) -> ApiError {
    map_service_error(anyhow::Error::new(error))
}

/// Status, code and message of the JSON answer for `error`.
async fn answer(error: ApiError) -> (StatusCode, String, String) {
    let response = error.into_response();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let field = |name: &str| body["error"][name].as_str().unwrap().to_string();
    (status, field("code"), field("message"))
}

/// A policy refusal answers 403 with a code that says why, never 500, and
/// never echoes the policy's reason.
#[tokio::test]
async fn policy_refusals_are_forbidden_with_fixed_messages() {
    let cases = [
        (
            "Insufficient machine capabilities: missing SIGN",
            "FORBIDDEN",
        ),
        (zid_policy::MACHINE_REVOKED_REASON, "MACHINE_REVOKED"),
        (zid_policy::IDENTITY_FROZEN_REASON, "IDENTITY_FROZEN"),
    ];
    for (reason, code) in cases {
        let core = IdentityCoreError::PolicyDenied(reason.to_string());
        let methods = AuthMethodsError::PolicyDenied(reason.to_string());
        for error in [map(core), map(methods)] {
            let (status, got, message) = answer(error).await;
            assert_eq!((status, got.as_str()), (StatusCode::FORBIDDEN, code));
            assert!(!message.contains("SIGN"), "{message}");
        }
    }
}

/// "revoked" in a message is no longer read as a revoked machine: each
/// revocation-flavoured error maps by its own type.
#[tokio::test]
async fn revoked_errors_map_by_type_not_by_word() {
    let id = Uuid::nil();
    let cases = [
        (map(AuthMethodsError::MachineRevoked(id)), "MACHINE_REVOKED"),
        (map(SessionError::MachineRevoked), "MACHINE_REVOKED"),
        (
            map(zid_policy::PolicyError::MachineRevoked),
            "MACHINE_REVOKED",
        ),
        (map(IdentityCoreError::AlreadyRevoked(id)), "CONFLICT"),
        (map(SessionError::TokenFamilyRevoked), "UNAUTHORIZED"),
        (
            map(SessionError::SessionRevoked {
                reason: "user".into(),
            }),
            "UNAUTHORIZED",
        ),
        (map(AuthMethodsError::OAuthLinkRevoked), "FORBIDDEN"),
        (map(AuthMethodsError::WalletCredentialRevoked), "FORBIDDEN"),
        (
            map(IdentityCoreError::PolicyDenied("key revoked".into())),
            "FORBIDDEN",
        ),
        (
            map(AuthMethodsError::Other("token was revoked".into())),
            "INTERNAL_ERROR",
        ),
    ];
    for (error, code) in cases {
        let label = format!("{error:?}");
        assert_eq!(answer(error).await.1, code, "{label}");
    }
}

/// Ids, emails and storage details in service errors stay out of answers.
#[tokio::test]
async fn answers_never_echo_service_error_text() {
    let id = Uuid::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0);
    let secret = "relation users not found at 10.0.0.5";
    let errors = [
        map(IdentityCoreError::MachineNotFound(id)),
        map(IdentityCoreError::IdentityNotActive {
            status: zid_identity_core::IdentityStatus::Disabled,
            reason: secret.into(),
        }),
        map(AuthMethodsError::NonceMismatch {
            expected: "alice@example.com".into(),
            got: "eve@example.com".into(),
        }),
        map(AuthMethodsError::Storage(StorageError::Database(
            secret.into(),
        ))),
        map(AuthMethodsError::Other(format!("Wallet {secret}"))),
        map(SessionError::Other(secret.into())),
        map(AuthMethodsError::WalletMessageInvalid(secret.into())),
    ];
    for error in errors {
        let (_, code, message) = answer(error).await;
        for leaked in [&id.to_string(), "alice@", "eve@", "10.0.0.5", "relation"] {
            assert!(!message.contains(leaked), "{code}: {message}");
        }
    }
}

#[tokio::test]
async fn storage_failures_are_internal_with_a_generic_message() {
    let error = map(StorageError::Database("connection refused".into()));
    let (status, code, message) = answer(error).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(code, "INTERNAL_ERROR");
    assert_eq!(message, "An internal error occurred");
}

#[tokio::test]
async fn session_and_rate_limit_errors_have_client_statuses() {
    let cases = [
        (
            map(SessionError::RefreshTokenNotFound),
            StatusCode::UNAUTHORIZED,
        ),
        (map(SessionError::TokenExpired), StatusCode::UNAUTHORIZED),
        (
            map(SessionError::RefreshTokenReuse {
                token_family_id: Uuid::nil(),
                generation: 2,
            }),
            StatusCode::FORBIDDEN,
        ),
        (
            map(AuthMethodsError::RateLimitExceeded),
            StatusCode::TOO_MANY_REQUESTS,
        ),
        (
            map(IdentityCoreError::NotFrozen(Uuid::nil())),
            StatusCode::CONFLICT,
        ),
    ];
    for (error, expected) in cases {
        let label = format!("{error:?}");
        assert_eq!(answer(error).await.0, expected, "{label}");
    }
}

/// POST /v1/identity on a taken identity, machine or namespace ID answers
/// 409, as does a bare storage insert conflict.
#[tokio::test]
async fn creation_conflicts_are_409() {
    let id = Uuid::nil();
    let errors = [
        map(IdentityCoreError::IdentityAlreadyExists(id)),
        map(IdentityCoreError::MachineAlreadyExists(id)),
        map(IdentityCoreError::NamespaceAlreadyExists(id)),
        map(IdentityCoreError::Storage(StorageError::AlreadyExists)),
    ];
    for error in errors {
        let label = format!("{error:?}");
        let (status, code, _) = answer(error).await;
        assert_eq!(
            (status, code.as_str()),
            (StatusCode::CONFLICT, "CONFLICT"),
            "{label}"
        );
    }
}

/// Revoking another identity's machine must look like an unknown machine.
#[test]
fn machine_not_found_is_not_found() {
    let id = Uuid::nil();
    assert!(matches!(
        map(IdentityCoreError::MachineNotFound(id)),
        ApiError::NotFound(_)
    ));
    let not_owned = AuthMethodsError::MachineNotOwned {
        machine_id: id,
        identity_id: id,
    };
    assert!(matches!(map(not_owned), ApiError::NotFound(_)));
    let session_not_owned = SessionError::MachineNotOwned {
        machine_id: id,
        identity_id: id,
    };
    assert!(matches!(map(session_not_owned), ApiError::NotFound(_)));
}

#[test]
fn email_account_errors_map_to_client_errors() {
    use AuthMethodsError as E;
    assert!(matches!(map(E::EmailUnavailable), ApiError::Conflict(_)));
    assert!(matches!(map(E::InvalidEmailToken), ApiError::InvalidToken));
    assert!(matches!(
        map(E::EmailNotVerified),
        ApiError::EmailNotVerified
    ));
    assert!(matches!(
        map(E::SignUpStartedElsewhere),
        ApiError::SignUpRestartRequired
    ));
    let status = |e: ApiError| e.into_response().status();
    assert_eq!(status(ApiError::EmailNotVerified), StatusCode::FORBIDDEN);
    assert_eq!(status(ApiError::InvalidToken), StatusCode::BAD_REQUEST);
    assert_eq!(
        status(ApiError::SignUpRestartRequired),
        StatusCode::BAD_REQUEST
    );
}

#[test]
fn credential_errors_map_to_client_errors_without_echoing_input() {
    use AuthMethodsError as E;
    let missing = E::SignInMethodNotFound {
        credential_type: "email".into(),
        identifier: "alice@example.com".into(),
    };
    match map(missing) {
        ApiError::NotFound(message) => assert!(!message.contains("alice@"), "{message}"),
        other => panic!("expected NotFound, got {other:?}"),
    }
    assert!(matches!(map(E::LastSignInMethod), ApiError::Conflict(_)));
    assert!(matches!(
        map(E::CredentialChangeInProgress),
        ApiError::Conflict(_)
    ));
}

#[test]
fn wallet_errors_map_to_client_errors() {
    use AuthMethodsError as E;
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
    let error = IdentityCoreError::InsufficientPermissions {
        role: NamespaceRole::Member,
        action: "add members".to_string(),
    };
    assert!(matches!(map(error), ApiError::Forbidden(_)));
}

#[test]
fn oauth_errors_are_client_errors() {
    use AuthMethodsError as E;
    let status = |error: E| map(error).into_response().status();
    let cases = [
        (
            E::OAuthProviderNotConfigured("epic_games".into()),
            StatusCode::BAD_REQUEST,
        ),
        (E::OAuthStateInvalid, StatusCode::BAD_REQUEST),
        (E::OAuthAccountLinkedElsewhere, StatusCode::CONFLICT),
        (E::OAuthProviderAlreadyLinked, StatusCode::CONFLICT),
        (E::OAuthLinkRevoked, StatusCode::FORBIDDEN),
        (E::MissingNonce, StatusCode::BAD_REQUEST),
    ];
    for (error, expected) in cases {
        let label = error.to_string();
        assert_eq!(status(error), expected, "{label}");
    }
}

#[test]
fn unconfigured_provider_message_names_the_provider() {
    let error = AuthMethodsError::OAuthProviderNotConfigured("x".into());
    match map(error) {
        ApiError::InvalidRequest(message) => {
            assert_eq!(message, "OAuth provider x is not configured")
        }
        other => panic!("expected InvalidRequest, got {other:?}"),
    }
}

#[test]
fn locked_logins_answer_429_with_retry_after() {
    let error = AuthMethodsError::TooManyLoginAttempts {
        retry_after_secs: 42,
    };
    let response = map(error).into_response();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after = response.headers().get(axum::http::header::RETRY_AFTER);
    assert_eq!(retry_after.and_then(|v| v.to_str().ok()), Some("42"));
}

#[test]
fn identity_request_limit_answers_429_with_rate_limit_headers() {
    let response = ApiError::RequestLimitExceeded {
        limit: 1000,
        reset_at: 1_800_000_000,
        retry_after_secs: 3600,
    }
    .into_response();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    assert_eq!(header("retry-after").as_deref(), Some("3600"));
    assert_eq!(header("x-ratelimit-limit").as_deref(), Some("1000"));
    assert_eq!(header("x-ratelimit-remaining").as_deref(), Some("0"));
    assert_eq!(header("x-ratelimit-reset").as_deref(), Some("1800000000"));
}

#[tokio::test]
async fn upgrade_refusals_have_their_own_codes() {
    let stale = map(IdentityCoreError::ReauthenticationRequired { max_age_secs: 300 });
    let (status, code, message) = answer(stale).await;
    assert_eq!(
        (status, code.as_str()),
        (StatusCode::UNAUTHORIZED, "REAUTH_REQUIRED")
    );
    assert!(message.contains("300"), "{message}");
    let done = map(IdentityCoreError::AlreadySelfSovereign(Uuid::nil()));
    let (status, code, _) = answer(done).await;
    assert_eq!(
        (status, code.as_str()),
        (StatusCode::CONFLICT, "ALREADY_SELF_SOVEREIGN")
    );
    let bad = map(IdentityCoreError::InvalidUpgradeRequest(
        "secret detail".into(),
    ));
    let (status, _, message) = answer(bad).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!message.contains("secret detail"));
}

/// Low 9 and 13: refused personal-namespace changes and lost races are
/// conflicts, a void or missing invite is not found.
#[tokio::test]
async fn namespace_invite_and_race_errors_map_to_client_errors() {
    let id = Uuid::nil();
    let cases = [
        (
            IdentityCoreError::PersonalNamespace(id),
            StatusCode::CONFLICT,
        ),
        (
            IdentityCoreError::ConcurrentUpdate {
                what: "identity",
                id,
            },
            StatusCode::CONFLICT,
        ),
        (
            IdentityCoreError::InviteNotFound {
                identity_id: id,
                namespace_id: id,
            },
            StatusCode::NOT_FOUND,
        ),
        (
            IdentityCoreError::NamespaceNotFound(id),
            StatusCode::NOT_FOUND,
        ),
    ];
    for (error, expected) in cases {
        let label = format!("{error:?}");
        assert_eq!(answer(map(error)).await.0, expected, "{label}");
    }
}

/// Profile refusals keep their status and fixed message (field and limit).
#[tokio::test]
async fn profile_errors_map_to_their_statuses() {
    use zid_identity_core::ProfileError as P;
    let cases = [
        (
            P::TooLong {
                field: "bio",
                max: 500,
            },
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
        ),
        (
            P::ControlCharacters { field: "name" },
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
        ),
        (P::EmptyAvatar, StatusCode::BAD_REQUEST, "INVALID_REQUEST"),
        (
            P::AvatarTooLarge { max_bytes: 10 },
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
        ),
        (
            P::UnsupportedImage,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "UNSUPPORTED_MEDIA_TYPE",
        ),
    ];
    for (error, status, code) in cases {
        let expected_message = error.to_string();
        let (got_status, got_code, message) = answer(map(IdentityCoreError::from(error))).await;
        assert_eq!((got_status, got_code.as_str()), (status, code));
        assert_eq!(message, expected_message);
    }
}
