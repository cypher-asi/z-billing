//! Resend (https://resend.com) email provider over its HTTP API.

use async_trait::async_trait;

use super::{EmailError, EmailMessage, EmailSender, EMAIL_SEND_TIMEOUT};

/// Resend's send-email endpoint.
pub(super) const RESEND_ENDPOINT: &str = "https://api.resend.com/emails";

/// Longest provider error body kept for logs.
const MAX_ERROR_BODY: usize = 512;

/// Sends through `POST /emails` with a bearer API key.
pub struct ResendSender {
    client: reqwest::Client,
    api_key: String,
    from: String,
    endpoint: String,
}

impl ResendSender {
    /// Sender for the public Resend API.
    pub fn new(api_key: String, from: String) -> Self {
        Self::with_endpoint(api_key, from, RESEND_ENDPOINT.to_string())
    }

    /// Sender for another endpoint (tests use a local mock).
    pub fn with_endpoint(api_key: String, from: String, endpoint: String) -> Self {
        let client = reqwest::Client::builder()
            .timeout(EMAIL_SEND_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            api_key,
            from,
            endpoint,
        }
    }
}

#[async_trait]
impl EmailSender for ResendSender {
    async fn send(&self, message: &EmailMessage) -> Result<(), EmailError> {
        let body = serde_json::json!({
            "from": self.from,
            "to": [message.to],
            "subject": message.subject,
            "text": message.text,
            "html": message.html,
        });
        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| EmailError::Transport(e.without_url().to_string()))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        // Validation errors may quote the recipient; logs must not.
        let mut body = response
            .text()
            .await
            .unwrap_or_default()
            .replace(&message.to, "[recipient]");
        truncate_at_char_boundary(&mut body, MAX_ERROR_BODY);
        Err(EmailError::Rejected {
            status: status.as_u16(),
            body,
        })
    }
}

/// Cut `text` to at most `max` bytes without splitting a character.
pub(super) fn truncate_at_char_boundary(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let cut = (0..=max)
        .rev()
        .find(|&i| text.is_char_boundary(i))
        .unwrap_or(0);
    text.truncate(cut);
}
