//! Webhook signing and delivery implementation.
//!
//! # Signature
//!
//! Every delivery attempt carries `X-ZeroAuth-Timestamp: <t>` and
//! `X-ZeroAuth-Signature: sha256=<hex>`, where `<hex>` is
//! `HMAC-SHA256(secret, "<t>.<raw body>")`. `<t>` is the attempt's time
//! (Unix seconds), not the event's, and is signed afresh on every retry.
//! A receiver recomputes the HMAC over the exact bytes it received and
//! refuses timestamps further than [`WEBHOOK_TIMESTAMP_TOLERANCE_SECS`] from
//! its clock ([`verify_webhook_signature`]), so a captured delivery cannot
//! be replayed after that window; within it, receivers dedupe on
//! `X-ZeroAuth-Event-Id`.

use crate::types::*;
use crate::webhook_target::{check_webhook_url, pinned_client};
use crate::{Error, Result};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Prefix of the `X-ZeroAuth-Signature` value.
const SIGNATURE_PREFIX: &str = "sha256=";

/// Largest distance between a delivery's signed timestamp and the
/// receiver's clock that [`verify_webhook_signature`] accepts (5 minutes).
pub const WEBHOOK_TIMESTAMP_TOLERANCE_SECS: u64 = 300;

/// One signed delivery attempt: the exact body sent, the attempt time and
/// the signature over both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedDelivery {
    /// JSON of the event, sent as is.
    pub body: Vec<u8>,
    /// Attempt time (Unix seconds), sent as `X-ZeroAuth-Timestamp`.
    pub timestamp: u64,
    /// `sha256=<hex>`, sent as `X-ZeroAuth-Signature`.
    pub signature: String,
}

fn webhook_mac(timestamp: u64, body: &[u8], webhook_secret: &[u8; 32]) -> Result<HmacSha256> {
    let mut mac = HmacSha256::new_from_slice(webhook_secret)
        .map_err(|e| Error::Other(format!("HMAC initialization failed: {e}")))?;
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    Ok(mac)
}

/// Sign `body` as delivered at `timestamp`: `sha256=<hex>` of
/// `HMAC-SHA256(secret, "{timestamp}.{body}")`.
pub fn sign_webhook(timestamp: u64, body: &[u8], webhook_secret: &[u8; 32]) -> Result<String> {
    let mac = webhook_mac(timestamp, body, webhook_secret)?;
    Ok(format!(
        "{SIGNATURE_PREFIX}{}",
        hex::encode(mac.finalize().into_bytes())
    ))
}

/// Serialize `event` and sign it for an attempt at `timestamp`.
pub fn sign_delivery(
    event: &RevocationEvent,
    webhook_secret: &[u8; 32],
    timestamp: u64,
) -> Result<SignedDelivery> {
    let body = serde_json::to_vec(event).map_err(|e| Error::Serialization(e.to_string()))?;
    let signature = sign_webhook(timestamp, &body, webhook_secret)?;
    Ok(SignedDelivery {
        body,
        timestamp,
        signature,
    })
}

/// Receiver-side check of a delivery: `signature` (the
/// `X-ZeroAuth-Signature` header) is the HMAC of `timestamp` (the
/// `X-ZeroAuth-Timestamp` header) and the raw `body`, compared in constant
/// time, and `timestamp` is within [`WEBHOOK_TIMESTAMP_TOLERANCE_SECS`] of
/// `now`.
pub fn verify_webhook_signature(
    timestamp: u64,
    body: &[u8],
    signature: &str,
    webhook_secret: &[u8; 32],
    now: u64,
) -> bool {
    if now.abs_diff(timestamp) > WEBHOOK_TIMESTAMP_TOLERANCE_SECS {
        return false;
    }
    let Some(tag) = signature
        .strip_prefix(SIGNATURE_PREFIX)
        .and_then(|hex_tag| hex::decode(hex_tag).ok())
    else {
        return false;
    };
    webhook_mac(timestamp, body, webhook_secret).is_ok_and(|mac| mac.verify_slice(&tag).is_ok())
}

/// Deliver `event` once to the configured webhook, signed for an attempt at
/// `attempted_at` (Unix seconds; the caller's clock at this attempt).
///
/// The URL is checked again and its host resolved and checked (see
/// [`crate::webhook_target`]); the request goes only to those addresses and
/// follows no redirect. A refused target fails with
/// [`Error::InvalidWebhookUrl`]; a redirect counts as a client error.
pub async fn deliver_webhook(
    event: &RevocationEvent,
    webhook_config: &WebhookConfig,
    allow_loopback: bool,
    attempted_at: u64,
) -> Result<DeliveryStatus> {
    let delivery = sign_delivery(event, &webhook_config.secret, attempted_at)?;
    let target = check_webhook_url(&webhook_config.url, allow_loopback)?;
    let addrs = target.resolve(allow_loopback).await?;
    let client = pinned_client(&target, addrs)?;
    let response = client
        .post(target.url().clone())
        .header("Content-Type", "application/json")
        .header("X-ZeroAuth-Event-Id", event.event_id.to_string())
        .header("X-ZeroAuth-Signature", delivery.signature)
        .header("X-ZeroAuth-Timestamp", delivery.timestamp.to_string())
        .header("X-ZeroAuth-Sequence", event.sequence.to_string())
        .header("X-ZeroAuth-Event-Type", event.event_type.event_name())
        .body(delivery.body)
        .send()
        .await?;
    Ok(delivery_status(response.status()))
}

/// 2xx is delivered; 3xx (redirects are not followed) and 4xx are the
/// receiver's configuration and not retried; the rest is retried.
fn delivery_status(status: reqwest::StatusCode) -> DeliveryStatus {
    if status.is_success() {
        DeliveryStatus::Success
    } else if status.is_redirection() || status.is_client_error() {
        DeliveryStatus::ClientError
    } else {
        DeliveryStatus::ServerError
    }
}

/// Calculate next retry delay (exponential backoff)
///
/// # Formula
/// delay = BASE_DELAY * 2^(attempt - 1)
///
/// # Example
/// - Attempt 1: 60 seconds
/// - Attempt 2: 120 seconds (2 min)
/// - Attempt 3: 240 seconds (4 min)
/// - Attempt 4: 480 seconds (8 min)
/// - Attempt 5: 960 seconds (16 min)
/// - Attempt 6: 1920 seconds (32 min)
/// - Attempt 7: 3840 seconds (64 min)
pub fn calculate_retry_delay(attempt: u32) -> u64 {
    const BASE_DELAY_SECONDS: u64 = 60;
    BASE_DELAY_SECONDS * 2u64.pow(attempt.saturating_sub(1))
}

/// Check if webhook should be abandoned
///
/// # Abandonment Criteria
/// - After 7 attempts (max retries)
/// - Or after 7 days since first attempt
pub fn should_abandon_webhook(attempt: u32, first_attempt_at: u64, current_time: u64) -> bool {
    const MAX_ATTEMPTS: u32 = 7;
    const MAX_RETENTION_SECONDS: u64 = 7 * 24 * 3600; // 7 days

    attempt >= MAX_ATTEMPTS || (current_time - first_attempt_at) >= MAX_RETENTION_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn create_test_event() -> RevocationEvent {
        RevocationEvent {
            event_id: Uuid::new_v4(),
            event_type: EventType::MachineRevoked,
            namespace_id: Uuid::new_v4(),
            identity_id: Uuid::new_v4(),
            machine_id: Some(Uuid::new_v4()),
            session_id: None,
            sequence: 12345,
            timestamp: 1705320000,
            reason: "Test revocation".to_string(),
        }
    }

    const SENT_AT: u64 = 1_705_320_600;

    #[test]
    fn test_webhook_signing() {
        let secret = [0u8; 32];

        let signature = sign_webhook(SENT_AT, b"{}", &secret).unwrap();
        assert!(signature.starts_with("sha256="));
        assert_eq!(signature.len(), 71); // "sha256=" + 64 hex chars
    }

    #[test]
    fn signature_covers_the_attempt_time_not_the_event_time() {
        let event = create_test_event();
        let secret = [0u8; 32];

        let delivery = sign_delivery(&event, &secret, SENT_AT).unwrap();
        assert_eq!(delivery.timestamp, SENT_AT);
        assert_eq!(delivery.body, serde_json::to_vec(&event).unwrap());
        assert!(verify_webhook_signature(
            SENT_AT,
            &delivery.body,
            &delivery.signature,
            &secret,
            SENT_AT + 10
        ));
        assert!(!verify_webhook_signature(
            event.timestamp,
            &delivery.body,
            &delivery.signature,
            &secret,
            event.timestamp
        ));
    }

    #[test]
    fn verification_refuses_wrong_secret_tampered_body_and_bad_format() {
        let event = create_test_event();
        let secret = [0u8; 32];
        let delivery = sign_delivery(&event, &secret, SENT_AT).unwrap();
        let mut tampered = delivery.body.clone();
        tampered.push(b' ');
        let bare_hex = delivery.signature.trim_start_matches("sha256=");

        let cases: [(&str, &[u8], &str, [u8; 32]); 4] = [
            ("wrong secret", &delivery.body, &delivery.signature, [1; 32]),
            ("tampered body", &tampered, &delivery.signature, secret),
            ("missing prefix", &delivery.body, bare_hex, secret),
            ("not hex", &delivery.body, "sha256=zz", secret),
        ];
        for (case, body, signature, key) in cases {
            assert!(
                !verify_webhook_signature(SENT_AT, body, signature, &key, SENT_AT),
                "{case}"
            );
        }
    }

    #[test]
    fn verification_refuses_timestamps_outside_the_tolerance() {
        let secret = [0u8; 32];
        let signature = sign_webhook(SENT_AT, b"{}", &secret).unwrap();
        let verify_at = |now| verify_webhook_signature(SENT_AT, b"{}", &signature, &secret, now);

        assert!(verify_at(SENT_AT + WEBHOOK_TIMESTAMP_TOLERANCE_SECS));
        assert!(verify_at(SENT_AT - WEBHOOK_TIMESTAMP_TOLERANCE_SECS));
        assert!(!verify_at(SENT_AT + WEBHOOK_TIMESTAMP_TOLERANCE_SECS + 1));
        assert!(!verify_at(SENT_AT - WEBHOOK_TIMESTAMP_TOLERANCE_SECS - 1));
    }

    #[test]
    fn test_retry_delay_calculation() {
        assert_eq!(calculate_retry_delay(1), 60); // 1 min
        assert_eq!(calculate_retry_delay(2), 120); // 2 min
        assert_eq!(calculate_retry_delay(3), 240); // 4 min
        assert_eq!(calculate_retry_delay(4), 480); // 8 min
        assert_eq!(calculate_retry_delay(5), 960); // 16 min
        assert_eq!(calculate_retry_delay(6), 1920); // 32 min
        assert_eq!(calculate_retry_delay(7), 3840); // 64 min
    }

    #[test]
    fn test_should_abandon_webhook_max_attempts() {
        let first_attempt = 1705320000;
        let current_time = first_attempt + 3600; // 1 hour later

        assert!(!should_abandon_webhook(1, first_attempt, current_time));
        assert!(!should_abandon_webhook(6, first_attempt, current_time));
        assert!(should_abandon_webhook(7, first_attempt, current_time));
        assert!(should_abandon_webhook(8, first_attempt, current_time));
    }

    #[test]
    fn test_should_abandon_webhook_max_retention() {
        let first_attempt = 1705320000;
        let seven_days = 7 * 24 * 3600;
        let current_time = first_attempt + seven_days;

        assert!(should_abandon_webhook(1, first_attempt, current_time));
        assert!(should_abandon_webhook(3, first_attempt, current_time));
    }

    #[test]
    fn test_event_type_names() {
        assert_eq!(EventType::MachineRevoked.event_name(), "machine.revoked");
        assert_eq!(EventType::SessionRevoked.event_name(), "session.revoked");
        assert_eq!(EventType::IdentityFrozen.event_name(), "identity.frozen");
        assert_eq!(
            EventType::IdentityDisabled.event_name(),
            "identity.disabled"
        );
    }
}
