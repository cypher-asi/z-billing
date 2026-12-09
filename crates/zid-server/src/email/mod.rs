//! Outgoing email: a small sender interface with one real provider.
//!
//! - [`resend::ResendSender`] (default, `EMAIL_PROVIDER=resend`): the Resend
//!   HTTP API, keyed by `RESEND_API_KEY`.
//! - [`LogSender`] (`EMAIL_PROVIDER=log`, dev and the desktop app): writes
//!   the message, link included, to the log instead of sending it. Refused
//!   in prod mode because the links are secrets.
//! - [`CapturedEmails`]: keeps messages in memory for tests.
//!
//! Without `RESEND_API_KEY` the server still starts: it logs an error at
//! startup and for every email it cannot send, and `/ready` reports
//! `"email": "not_configured"`.
//!
//! Emails are sent inside the request ([`Mailer::send_token`]), bounded by
//! [`EMAIL_SEND_TIMEOUT`]: on Vercel an instance may be frozen once its
//! response is out, so work left for after the response can be lost.
//! Endpoints that must not reveal whether an address has an account use
//! [`Mailer::send_enumeration_safe`], which pads every reply to a fixed
//! minimum longer than the slowest send.
//!
//! The outcome of the latest send and the From domain's status in the
//! Resend account are reported by `/ready` ([`Mailer::diagnostics`]), so a
//! failing setup is visible without access to the server logs.

mod config;
mod diagnostics;
mod resend;
mod status;
mod templates;

pub use config::{EmailConfig, EmailProvider, APP_BASE_URL_ENV, EMAIL_FROM_ENV};
pub use config::{DEFAULT_FROM, EMAIL_PROVIDER_ENV, RESEND_API_KEY_ENV};
pub use diagnostics::{DeliveryDiagnostics, SendOutcome};

use async_trait::async_trait;
use status::DeliveryStatus;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;
use zid_methods::IssuedEmailToken;
use zid_storage::AnyStorage;

/// Longest wait for the provider to accept one email.
pub const EMAIL_SEND_TIMEOUT: Duration = Duration::from_secs(3);

/// Shortest reply of endpoints that must not reveal whether an address has
/// an account: the send timeout plus room for the database work, so a reply
/// that sent an email takes as long as one that did not.
pub const ENUMERATION_SAFE_MIN_REPLY: Duration = Duration::from_millis(3500);

// The padding must outlast the slowest send, or a slow provider would show.
const _: () = assert!(ENUMERATION_SAFE_MIN_REPLY.as_millis() > EMAIL_SEND_TIMEOUT.as_millis());

/// One email to one recipient.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailMessage {
    /// Recipient address
    pub to: String,
    /// Subject line
    pub subject: String,
    /// Plain-text body
    pub text: String,
    /// HTML body
    pub html: String,
}

/// Why an email was not sent.
#[derive(Debug, thiserror::Error)]
pub enum EmailError {
    /// No provider credentials are configured
    #[error("email sending is not configured: set {RESEND_API_KEY_ENV}")]
    NotConfigured,
    /// The provider could not be reached
    #[error("email provider request failed: {0}")]
    Transport(String),
    /// The provider did not answer within the send timeout
    #[error("email provider did not answer within {0:?}")]
    Timeout(Duration),
    /// The provider refused the message
    #[error("email provider rejected the message ({status}, {cause}): {body}")]
    Rejected {
        /// HTTP status returned by the provider
        status: u16,
        /// Short category of the refusal, safe to report
        cause: String,
        /// Provider's error body (no message content)
        body: String,
    },
}

/// Something that delivers [`EmailMessage`]s.
#[async_trait]
pub trait EmailSender: Send + Sync {
    /// Deliver `message`.
    async fn send(&self, message: &EmailMessage) -> Result<(), EmailError>;

    /// Status of the From domain in the provider account, for providers
    /// that can tell (`verified`, `not_in_account`, ...).
    async fn sender_domain_status(&self) -> Option<String> {
        None
    }
}

/// Sender used when the configured provider has no credentials.
pub struct UnconfiguredSender;

#[async_trait]
impl EmailSender for UnconfiguredSender {
    async fn send(&self, _message: &EmailMessage) -> Result<(), EmailError> {
        Err(EmailError::NotConfigured)
    }
}

/// Dev sender: logs messages, links included, instead of sending them.
pub struct LogSender;

#[async_trait]
impl EmailSender for LogSender {
    async fn send(&self, message: &EmailMessage) -> Result<(), EmailError> {
        tracing::info!(
            to = %message.to,
            subject = %message.subject,
            body = %message.text,
            "Email not sent (EMAIL_PROVIDER=log)"
        );
        Ok(())
    }
}

/// In-memory outbox for tests.
#[derive(Clone, Default)]
pub struct CapturedEmails {
    messages: Arc<Mutex<Vec<EmailMessage>>>,
    arrived: Arc<Notify>,
}

impl std::fmt::Debug for CapturedEmails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapturedEmails").finish_non_exhaustive()
    }
}

impl CapturedEmails {
    /// Every message captured so far.
    pub fn all(&self) -> Vec<EmailMessage> {
        self.messages.lock().map(|m| m.clone()).unwrap_or_default()
    }

    /// Wait up to `timeout` until `count` messages to `to` were captured,
    /// then return them.
    pub async fn wait_for(&self, to: &str, count: usize, timeout: Duration) -> Vec<EmailMessage> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.arrived.notified();
            let found: Vec<EmailMessage> = self.all().into_iter().filter(|m| m.to == to).collect();
            if found.len() >= count {
                return found;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return found;
            }
        }
    }
}

#[async_trait]
impl EmailSender for CapturedEmails {
    async fn send(&self, message: &EmailMessage) -> Result<(), EmailError> {
        if let Ok(mut messages) = self.messages.lock() {
            messages.push(message.clone());
        }
        self.arrived.notify_waiters();
        Ok(())
    }
}

/// Turns issued tokens into emails and sends them within the request.
#[derive(Clone)]
pub struct Mailer {
    sender: Arc<dyn EmailSender>,
    app_base_url: String,
    from_domain: String,
    provider_name: &'static str,
    status: DeliveryStatus,
    send_timeout: Duration,
    min_reply: Duration,
}

impl Mailer {
    /// Mailer for `config`; reports at startup when emails cannot be sent.
    pub fn from_config(config: &EmailConfig) -> Self {
        let sender = config.build_sender();
        let provider_name = config.provider.status_name();
        if matches!(config.provider, EmailProvider::NotConfigured) {
            tracing::error!(
                "{RESEND_API_KEY_ENV} is not set: verification and password-reset emails \
                 will NOT be sent until it is configured"
            );
        } else {
            tracing::info!(provider = provider_name, "Email sending configured");
        }
        Self {
            sender,
            app_base_url: config.app_base_url.trim_end_matches('/').to_string(),
            from_domain: diagnostics::from_domain(&config.from),
            provider_name,
            status: DeliveryStatus::default(),
            send_timeout: EMAIL_SEND_TIMEOUT,
            min_reply: config.min_reply,
        }
    }

    /// Also keep the last send outcome in `storage`, so every instance's
    /// `/ready` reports it.
    pub fn with_status_store(mut self, storage: Arc<AnyStorage>) -> Self {
        self.status = self.status.with_store(storage);
        self
    }

    /// Delivery details for `/ready`: From domain, its provider status and
    /// the latest send outcome. Never includes keys or addresses.
    pub async fn diagnostics(&self) -> DeliveryDiagnostics {
        DeliveryDiagnostics {
            from_domain: self.from_domain.clone(),
            from_domain_status: self.status.domain_status(self.sender.as_ref()).await,
            last_send: self.status.last_send().await,
        }
    }

    /// Provider status for readiness reporting (`resend`, `log`, `capture`
    /// or `not_configured`).
    pub fn status(&self) -> &'static str {
        self.provider_name
    }

    /// Compose and send the email for `issued`, waiting at most the send
    /// timeout. The outcome is logged (purpose and recipient domain only),
    /// not returned: the caller's answer does not depend on delivery.
    pub async fn send_token(&self, issued: IssuedEmailToken) {
        let purpose = issued.purpose.as_str();
        let message = templates::compose(&issued, &self.app_base_url);
        let recipient_domain = recipient_domain(&message.to);
        let result = self.deliver(&message).await;
        match &result {
            Ok(()) => tracing::info!(purpose, recipient_domain, "Email sent"),
            Err(e) => tracing::error!(purpose, recipient_domain, error = %e, "Email not sent"),
        }
        self.status.record(SendOutcome::from_result(&result)).await;
    }

    /// Send `issued` when a token was issued, then wait until `started`
    /// plus the minimum reply time, so the reply takes as long whether or
    /// not the address has an account.
    pub async fn send_enumeration_safe(&self, started: Instant, issued: Option<IssuedEmailToken>) {
        if let Some(issued) = issued {
            self.send_token(issued).await;
        }
        tokio::time::sleep_until(started + self.min_reply).await;
    }

    async fn deliver(&self, message: &EmailMessage) -> Result<(), EmailError> {
        tokio::time::timeout(self.send_timeout, self.sender.send(message))
            .await
            .map_err(|_| EmailError::Timeout(self.send_timeout))?
    }
}

/// The part after `@`, enough to tell providers apart in logs without
/// naming the person.
fn recipient_domain(address: &str) -> &str {
    address
        .rsplit_once('@')
        .map_or("unknown", |(_, domain)| domain)
}

#[cfg(test)]
mod tests;
