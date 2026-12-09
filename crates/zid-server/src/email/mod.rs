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
//! Emails are sent from a background task ([`Mailer::send_token`]) so the
//! response time of an endpoint does not reveal whether an address exists.

mod config;
mod resend;
mod templates;

pub use config::{EmailConfig, EmailProvider, APP_BASE_URL_ENV, EMAIL_FROM_ENV};
pub use config::{EMAIL_PROVIDER_ENV, RESEND_API_KEY_ENV};

use async_trait::async_trait;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use zid_methods::IssuedEmailToken;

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
    /// The provider could not be reached or timed out
    #[error("email provider request failed: {0}")]
    Transport(String),
    /// The provider refused the message
    #[error("email provider rejected the message ({status}): {body}")]
    Rejected {
        /// HTTP status returned by the provider
        status: u16,
        /// Provider's error body (no message content)
        body: String,
    },
}

/// Something that delivers [`EmailMessage`]s.
#[async_trait]
pub trait EmailSender: Send + Sync {
    /// Deliver `message`.
    async fn send(&self, message: &EmailMessage) -> Result<(), EmailError>;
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

/// Turns issued tokens into emails and sends them in the background.
#[derive(Clone)]
pub struct Mailer {
    sender: Arc<dyn EmailSender>,
    app_base_url: String,
    provider_name: &'static str,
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
            provider_name,
        }
    }

    /// Provider status for readiness reporting (`resend`, `log`, `capture`
    /// or `not_configured`).
    pub fn status(&self) -> &'static str {
        self.provider_name
    }

    /// Compose and send the email for `issued` without waiting for delivery.
    pub fn send_token(&self, issued: IssuedEmailToken) {
        let message = templates::compose(&issued, &self.app_base_url);
        let sender = Arc::clone(&self.sender);
        let purpose = issued.purpose.as_str();
        tokio::spawn(async move {
            match sender.send(&message).await {
                Ok(()) => tracing::info!(purpose, "Email sent"),
                Err(e) => tracing::error!(purpose, error = %e, "Email not sent"),
            }
        });
    }
}

#[cfg(test)]
mod tests;
