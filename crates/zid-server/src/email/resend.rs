//! Resend (https://resend.com) email provider over its HTTP API.
//!
//! Every request carries a `User-Agent`: Resend's edge rejects requests
//! without one (403, error 1010), and reqwest sends none by default.

use async_trait::async_trait;
use serde::Deserialize;

use super::diagnostics::{classify_rejection, from_domain, sanitize_cause};
use super::{EmailError, EmailMessage, EmailSender, EMAIL_SEND_TIMEOUT};

/// Base URL of the Resend API.
pub(super) const RESEND_API_BASE: &str = "https://api.resend.com";

/// `User-Agent` of every request to Resend.
pub(super) const USER_AGENT: &str = concat!("zid-server/", env!("CARGO_PKG_VERSION"));

/// Longest provider error body kept for logs.
const MAX_ERROR_BODY: usize = 512;

/// Sends through `POST /emails` with a bearer API key.
pub struct ResendSender {
    client: reqwest::Client,
    api_key: String,
    from: String,
    api_base: String,
}

/// One entry of `GET /domains`.
#[derive(Deserialize)]
struct Domain {
    name: String,
    #[serde(default)]
    status: String,
}

/// Answer of `GET /domains`.
#[derive(Deserialize)]
struct DomainList {
    #[serde(default)]
    data: Vec<Domain>,
}

impl ResendSender {
    /// Sender for the public Resend API.
    pub fn new(api_key: String, from: String) -> Self {
        Self::with_api_base(api_key, from, RESEND_API_BASE.to_string())
    }

    /// Sender for another API base URL (tests use a local mock).
    pub fn with_api_base(api_key: String, from: String, api_base: String) -> Self {
        let client = reqwest::Client::builder()
            .timeout(EMAIL_SEND_TIMEOUT)
            .user_agent(USER_AGENT)
            .build()
            // Building only fails when the TLS backend cannot load; the
            // default client keeps the outer send timeout and still names
            // itself through the per-request header below.
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            api_key,
            from,
            api_base: api_base.trim_end_matches('/').to_string(),
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}/{path}", self.api_base))
            .bearer_auth(&self.api_key)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
    }

    /// Status of the From domain in the key's account, from `GET /domains`.
    async fn lookup_from_domain(&self) -> String {
        let response = match self.request(reqwest::Method::GET, "domains").send().await {
            Ok(response) => response,
            Err(_) => return "check_failed".to_string(),
        };
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return classify_rejection(status.as_u16(), &body);
        }
        let Ok(list) = serde_json::from_str::<DomainList>(&body) else {
            return "check_failed".to_string();
        };
        let wanted = from_domain(&self.from);
        list.data
            .iter()
            .find(|domain| domain.name.eq_ignore_ascii_case(&wanted))
            .map_or_else(
                || "not_in_account".to_string(),
                |domain| sanitize_cause(&domain.status).unwrap_or_else(|| "unknown".into()),
            )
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
            .request(reqwest::Method::POST, "emails")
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
            cause: classify_rejection(status.as_u16(), &body),
            body,
        })
    }

    async fn sender_domain_status(&self) -> Option<String> {
        Some(self.lookup_from_domain().await)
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
