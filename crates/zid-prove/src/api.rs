//! Thin JSON-over-HTTP client for zid-server with timeouts on every call.

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::Value;
use std::time::Duration;

/// Longest a single request may take; a live serverless cold start fits.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Wait after an HTTP 429 before the single retry (the server's window).
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(61);

/// Longest response body echoed into an error message.
const MAX_ERROR_BODY: usize = 300;

/// A zid-server at one base URL.
pub struct Api {
    client: reqwest::Client,
    base: String,
}

/// Status and parsed body of a response (non-JSON bodies become a string).
pub struct Reply {
    pub status: u16,
    pub body: Value,
    /// The first attempt was rate limited and this is the retry, sent a
    /// minute later: anything short-lived in the request may have expired.
    pub retried: bool,
}

impl Api {
    pub fn new(base_url: &str) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent("zauth-proof/1 (test data)")
            .build()
            .context("building HTTP client")?;
        Ok(Self {
            client,
            base: base_url.trim_end_matches('/').to_string(),
        })
    }

    pub async fn get(&self, path: &str, token: Option<&str>) -> Result<Reply> {
        self.send(Method::GET, path, token, None).await
    }

    pub async fn post(&self, path: &str, token: Option<&str>, body: &Value) -> Result<Reply> {
        self.send(Method::POST, path, token, Some(body)).await
    }

    pub async fn patch(&self, path: &str, token: Option<&str>, body: &Value) -> Result<Reply> {
        self.send(Method::PATCH, path, token, Some(body)).await
    }

    pub async fn delete(&self, path: &str, token: Option<&str>, body: &Value) -> Result<Reply> {
        self.send(Method::DELETE, path, token, Some(body)).await
    }

    pub async fn put(&self, path: &str, token: Option<&str>, body: &Value) -> Result<Reply> {
        self.send(Method::PUT, path, token, Some(body)).await
    }

    /// Status of a GET without reading the body, for streaming endpoints
    /// (Server-Sent Events) whose body never ends.
    pub async fn get_status(&self, path: &str, token: Option<&str>) -> Result<u16> {
        let url = format!("{}{}", self.base, path);
        let mut request = self.client.get(&url);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .with_context(|| format!("GET {path}: request failed"))?;
        Ok(response.status().as_u16())
    }

    /// Send a request; on HTTP 429 (the server allows 100 requests per
    /// minute per IP) wait out the window once and retry.
    async fn send(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Reply> {
        let reply = self.send_once(method.clone(), path, token, body).await?;
        if reply.status != 429 {
            return Ok(reply);
        }
        println!("      (rate limited on {path}; waiting {RATE_LIMIT_WAIT:?} and retrying once)");
        tokio::time::sleep(RATE_LIMIT_WAIT).await;
        let mut reply = self.send_once(method, path, token, body).await?;
        reply.retried = true;
        Ok(reply)
    }

    async fn send_once(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Reply> {
        let url = format!("{}{}", self.base, path);
        let mut request = self.client.request(method.clone(), &url);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .await
            .with_context(|| format!("{method} {path}: request failed"))?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .with_context(|| format!("{method} {path}: reading body"))?;
        let body = match text.trim() {
            "" => Value::Null,
            trimmed => serde_json::from_str(trimmed).unwrap_or(Value::String(text)),
        };
        Ok(Reply {
            status,
            body,
            retried: false,
        })
    }
}

impl Reply {
    /// The body when the status is `expected`, else an error quoting the body.
    pub fn expect(self, expected: u16) -> Result<Value> {
        if self.status != expected {
            bail!(
                "expected HTTP {expected}, got {}: {}",
                self.status,
                short(&self.body)
            );
        }
        Ok(self.body)
    }

    /// The server's error code (`error.code`), when the body has one.
    pub fn error_code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }

    /// Error unless the status is `expected`; returns "HTTP <status> <code>".
    pub fn expect_error(&self, expected: u16) -> Result<String> {
        if self.status != expected {
            bail!(
                "expected HTTP {expected}, got {}: {}",
                self.status,
                short(&self.body)
            );
        }
        Ok(format!("HTTP {} {}", self.status, self.error_code()))
    }
}

/// A string field of `value`, or an error naming it.
pub fn field(value: &Value, name: &str) -> Result<String> {
    value[name]
        .as_str()
        .map(str::to_string)
        .with_context(|| format!("response has no string field `{name}`: {}", short(value)))
}

/// `value` as compact JSON, cut to a readable length.
pub fn short(value: &Value) -> String {
    let text = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if text.chars().count() > MAX_ERROR_BODY {
        let cut: String = text.chars().take(MAX_ERROR_BODY).collect();
        format!("{cut}...")
    } else {
        text
    }
}
