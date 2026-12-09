//! What `/ready` may say about email delivery.
//!
//! Invariant: nothing here carries the API key, a recipient address, a token
//! or the provider's free-text message (it can quote the account owner's
//! address). Only fixed outcome names, HTTP status codes, short cause
//! categories reduced to `[a-z0-9_]` and the From domain leave the server.
//!
//! The last send outcome has no time and no email kind on purpose: password
//! reset requests must not reveal whether an address has an account, and a
//! timestamp that moves only when an email went out would.

use serde::{Deserialize, Serialize};

use super::EmailError;

/// Storage key of the last send outcome in `CF_EMAIL_DELIVERY_STATUS`.
pub(super) const LAST_SEND_KEY: &str = "last_send";

/// Longest cause category reported.
const MAX_CAUSE_LEN: usize = 48;

/// Result of the most recent attempt to send an email (see the module docs
/// for why it has no time).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendOutcome {
    /// `sent`, `rejected`, `timeout`, `transport_error` or `not_configured`
    pub outcome: String,
    /// Provider's HTTP status when it answered with an error
    pub status: Option<u16>,
    /// Short category of the failure, e.g. `from_domain_not_verified`
    pub cause: Option<String>,
}

impl SendOutcome {
    /// Outcome of one attempt to send an email.
    pub fn from_result(result: &Result<(), EmailError>) -> Self {
        let (outcome, status, cause) = match result {
            Ok(()) => ("sent", None, None),
            Err(EmailError::NotConfigured) => ("not_configured", None, None),
            Err(EmailError::Transport(_)) => ("transport_error", None, None),
            Err(EmailError::Timeout(_)) => ("timeout", None, None),
            Err(EmailError::Rejected { status, cause, .. }) => {
                ("rejected", Some(*status), Some(cause.clone()))
            }
        };
        Self {
            outcome: outcome.to_string(),
            status,
            cause,
        }
    }
}

/// Email delivery details reported by `/ready`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliveryDiagnostics {
    /// Domain of the configured From address
    pub from_domain: String,
    /// That domain's status in the API key's Resend account (`verified`,
    /// `pending`, `not_in_account`, `restricted_api_key`, ...); absent when
    /// the provider is not Resend
    pub from_domain_status: Option<String>,
    /// Most recent send attempt seen by any instance
    pub last_send: Option<SendOutcome>,
}

/// Resend's error JSON: `{"statusCode":403,"name":"validation_error","message":"..."}`.
#[derive(Deserialize)]
struct ProviderError {
    #[serde(default)]
    name: String,
    #[serde(default)]
    message: String,
}

/// Short category of a Resend error answer with `status` and `body`.
///
/// Resend names most refusals `validation_error`, so the message is read to
/// tell the common setup problems apart; it is never reported itself.
pub(super) fn classify_rejection(status: u16, body: &str) -> String {
    let Ok(error) = serde_json::from_str::<ProviderError>(body) else {
        // A 403 that is not Resend's JSON comes from its edge, which blocks
        // requests without a User-Agent (Cloudflare error 1010).
        return if status == 403 && body.contains("1010") {
            "missing_user_agent".to_string()
        } else {
            format!("non_json_http_{status}")
        };
    };
    let message = error.message.to_lowercase();
    let known = [
        ("domain is not verified", "from_domain_not_verified"),
        ("testing emails", "testing_mode_own_address_only"),
        ("api key is invalid", "invalid_api_key"),
        ("user-agent", "missing_user_agent"),
        ("invalid `from`", "invalid_from_address"),
    ];
    if let Some((_, cause)) = known.iter().find(|(text, _)| message.contains(text)) {
        return (*cause).to_string();
    }
    sanitize_cause(&error.name).unwrap_or_else(|| format!("http_{status}"))
}

/// `name` cut to [`MAX_CAUSE_LEN`] characters of `[a-z0-9_]`, if any are left.
pub(super) fn sanitize_cause(name: &str) -> Option<String> {
    let clean: String = name
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .take(MAX_CAUSE_LEN)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

/// Domain part of a From value such as `zID <no-reply@zero.tech>`.
pub(super) fn from_domain(from: &str) -> String {
    let bracketed = match (from.rfind('<'), from.rfind('>')) {
        (Some(open), Some(close)) => from.get(open + 1..close),
        _ => None,
    };
    let address = bracketed.unwrap_or(from);
    address
        .rsplit_once('@')
        .map_or("", |(_, domain)| domain)
        .trim()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rejections_are_classified_without_their_message() {
        let cases = [
            (
                403,
                r#"{"statusCode":403,"name":"validation_error","message":"The zauth.zero.tech domain is not verified. Please, add and verify your domain on https://resend.com/domains"}"#,
                "from_domain_not_verified",
            ),
            (
                403,
                r#"{"statusCode":403,"name":"validation_error","message":"You can only send testing emails to your own email address (owner@corp.test)."}"#,
                "testing_mode_own_address_only",
            ),
            (
                401,
                r#"{"message":"API key is invalid","name":"validation_error","statusCode":401}"#,
                "invalid_api_key",
            ),
            (
                401,
                r#"{"name":"restricted_api_key","message":"This API key is restricted to only send emails"}"#,
                "restricted_api_key",
            ),
            (
                429,
                r#"{"name":"rate_limit_exceeded","message":"Too many requests"}"#,
                "rate_limit_exceeded",
            ),
            (422, r#"{"name":"Weird Name!","message":"?"}"#, "weirdname"),
            (500, r#"{"message":"boom"}"#, "http_500"),
            (403, "error code: 1010", "missing_user_agent"),
            (502, "<html>bad gateway</html>", "non_json_http_502"),
        ];
        for (status, body, expected) in cases {
            assert_eq!(classify_rejection(status, body), expected, "{body}");
        }
    }

    #[test]
    fn from_domain_reads_display_and_bare_addresses() {
        let cases = [
            ("zID <no-reply@zero.tech>", "zero.tech"),
            ("no-reply@Mail.Example.COM", "mail.example.com"),
            ("broken", ""),
        ];
        for (from, expected) in cases {
            assert_eq!(from_domain(from), expected, "{from}");
        }
    }

    #[test]
    fn outcomes_name_the_failure_kind_only() {
        let rejected = Err(EmailError::Rejected {
            status: 403,
            cause: "from_domain_not_verified".into(),
            body: "user@example.com secret".into(),
        });
        let outcome = SendOutcome::from_result(&rejected);
        assert_eq!(outcome.outcome, "rejected");
        assert_eq!(outcome.status, Some(403));
        assert_eq!(outcome.cause.as_deref(), Some("from_domain_not_verified"));
        let json = serde_json::to_string(&outcome).unwrap();
        assert!(!json.contains("user@example.com"), "{json}");

        let timeout = Err(EmailError::Timeout(Duration::from_secs(1)));
        let outcome = SendOutcome::from_result(&timeout);
        assert_eq!(
            (outcome.outcome.as_str(), outcome.status),
            ("timeout", None)
        );
        assert_eq!(SendOutcome::from_result(&Ok(())).outcome, "sent");
    }
}
