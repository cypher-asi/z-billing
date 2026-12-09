//! Email settings from the environment.

use anyhow::{bail, Result};
use std::sync::Arc;
use std::time::Duration;

use super::ENUMERATION_SAFE_MIN_REPLY;
use super::{resend::ResendSender, CapturedEmails, EmailSender, LogSender, UnconfiguredSender};

/// Selects the provider: `resend` (default) or `log`.
pub const EMAIL_PROVIDER_ENV: &str = "EMAIL_PROVIDER";
/// Resend API key (secret).
pub const RESEND_API_KEY_ENV: &str = "RESEND_API_KEY";
/// Sender address, e.g. `zID <no-reply@zero.tech>`; its domain must be
/// verified in the Resend account of `RESEND_API_KEY`.
pub const EMAIL_FROM_ENV: &str = "EMAIL_FROM";
/// Base URL of the web app the emailed links point to.
pub const APP_BASE_URL_ENV: &str = "APP_BASE_URL";

/// Sender when `EMAIL_FROM` is unset. `zero.tech` is the domain with Resend
/// DNS records (DKIM `resend._domainkey.zero.tech`, return path
/// `send.zero.tech`); `zauth.zero.tech` has none, so Resend refuses it.
/// `/ready` reports whether the domain is verified in the key's account.
pub const DEFAULT_FROM: &str = "zID <no-reply@zero.tech>";
const DEFAULT_APP_BASE_URL: &str = "https://zauth.zero.tech";

/// Which sender delivers email.
#[derive(Clone)]
pub enum EmailProvider {
    /// Resend with this API key
    Resend {
        /// API key (never printed)
        api_key: String,
    },
    /// Resend selected but `RESEND_API_KEY` missing: nothing is sent
    NotConfigured,
    /// Log instead of sending (dev, desktop)
    Log,
    /// Keep in memory (tests)
    Capture(CapturedEmails),
}

impl std::fmt::Debug for EmailProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.status_name())
    }
}

impl EmailProvider {
    /// Short name reported by `/ready`.
    pub fn status_name(&self) -> &'static str {
        match self {
            Self::Resend { .. } => "resend",
            Self::NotConfigured => "not_configured",
            Self::Log => "log",
            Self::Capture(_) => "capture",
        }
    }
}

/// Email provider, sender address and link base.
#[derive(Debug, Clone)]
pub struct EmailConfig {
    /// Who delivers
    pub provider: EmailProvider,
    /// `From` address
    pub from: String,
    /// Base URL of `/verify-email` and `/reset-password` links
    pub app_base_url: String,
    /// Shortest reply of endpoints that must not reveal whether an address
    /// has an account ([`ENUMERATION_SAFE_MIN_REPLY`] by default)
    pub min_reply: Duration,
}

impl EmailConfig {
    /// Settings that log emails instead of sending them (desktop, tests).
    pub fn log() -> Self {
        Self::with_provider(EmailProvider::Log)
    }

    /// Default sender and link base with `provider`.
    pub fn with_provider(provider: EmailProvider) -> Self {
        Self {
            provider,
            from: DEFAULT_FROM.to_string(),
            app_base_url: DEFAULT_APP_BASE_URL.to_string(),
            min_reply: ENUMERATION_SAFE_MIN_REPLY,
        }
    }

    /// Read the `EMAIL_*`, `RESEND_API_KEY` and `APP_BASE_URL` variables.
    /// `allow_log` is false in prod, where logging links would leak them.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>, allow_log: bool) -> Result<Self> {
        let value = |name: &str| {
            lookup(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let provider = match value(EMAIL_PROVIDER_ENV)
            .as_deref()
            .map(str::to_lowercase)
            .as_deref()
        {
            None | Some("resend") => match value(RESEND_API_KEY_ENV) {
                Some(api_key) => EmailProvider::Resend { api_key },
                None => EmailProvider::NotConfigured,
            },
            Some("log") if allow_log => EmailProvider::Log,
            Some("log") => bail!("{EMAIL_PROVIDER_ENV}=log is only allowed with RUN_MODE=dev"),
            Some(other) => bail!("{EMAIL_PROVIDER_ENV} must be resend or log, not {other}"),
        };
        Ok(Self {
            provider,
            from: value(EMAIL_FROM_ENV).unwrap_or_else(|| DEFAULT_FROM.to_string()),
            app_base_url: value(APP_BASE_URL_ENV)
                .unwrap_or_else(|| DEFAULT_APP_BASE_URL.to_string()),
            min_reply: ENUMERATION_SAFE_MIN_REPLY,
        })
    }

    pub(super) fn build_sender(&self) -> Arc<dyn EmailSender> {
        match &self.provider {
            EmailProvider::Resend { api_key } => {
                Arc::new(ResendSender::new(api_key.clone(), self.from.clone()))
            }
            EmailProvider::NotConfigured => Arc::new(UnconfiguredSender),
            EmailProvider::Log => Arc::new(LogSender),
            EmailProvider::Capture(captured) => Arc::new(captured.clone()),
        }
    }
}
