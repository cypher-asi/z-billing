//! Delivery status shared with `/ready`: the last send outcome and the From
//! domain's standing in the provider account.
//!
//! - The last outcome is kept in memory and, when a store is attached, in
//!   `CF_EMAIL_DELIVERY_STATUS`, so `/ready` on any instance can show it.
//!   Store errors are logged and never fail a send.
//! - The domain lookup costs a provider request, so its answer is cached
//!   per instance for [`DOMAIN_STATUS_TTL`]; failed lookups are not cached.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use zid_storage::{AnyStorage, Storage, CF_EMAIL_DELIVERY_STATUS};

use super::diagnostics::{SendOutcome, LAST_SEND_KEY};
use super::EmailSender;

/// How long a domain lookup answer is reused.
pub(super) const DOMAIN_STATUS_TTL: Duration = Duration::from_secs(600);

/// Longest wait for the domain lookup.
pub(super) const DOMAIN_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// Domain lookup answer that is retried on the next call.
const CHECK_FAILED: &str = "check_failed";

/// Last send outcome and cached domain status of one mailer.
#[derive(Clone, Default)]
pub(super) struct DeliveryStatus {
    last_send: Arc<Mutex<Option<SendOutcome>>>,
    store: Option<Arc<AnyStorage>>,
    domain: Arc<Mutex<Option<(Instant, String)>>>,
}

impl DeliveryStatus {
    /// Also persist outcomes in `store`.
    pub fn with_store(mut self, store: Arc<AnyStorage>) -> Self {
        self.store = Some(store);
        self
    }

    /// Remember `outcome` as the most recent send.
    pub async fn record(&self, outcome: SendOutcome) {
        if let Some(store) = &self.store {
            if let Err(e) = store
                .put(CF_EMAIL_DELIVERY_STATUS, &LAST_SEND_KEY, &outcome)
                .await
            {
                tracing::warn!(error = %e, "Email delivery status not stored");
            }
        }
        if let Ok(mut last) = self.last_send.lock() {
            *last = Some(outcome);
        }
    }

    /// Most recent send outcome: the stored one, else this instance's.
    pub async fn last_send(&self) -> Option<SendOutcome> {
        if let Some(store) = &self.store {
            match store.get(CF_EMAIL_DELIVERY_STATUS, &LAST_SEND_KEY).await {
                Ok(Some(outcome)) => return Some(outcome),
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "Email delivery status not readable"),
            }
        }
        self.last_send.lock().ok().and_then(|last| last.clone())
    }

    /// From domain status reported by `sender`, cached.
    pub async fn domain_status(&self, sender: &dyn EmailSender) -> Option<String> {
        if let Some(cached) = self.cached_domain_status() {
            return Some(cached);
        }
        let status = tokio::time::timeout(DOMAIN_CHECK_TIMEOUT, sender.sender_domain_status())
            .await
            .unwrap_or_else(|_| Some(CHECK_FAILED.to_string()))?;
        if status != CHECK_FAILED {
            if let Ok(mut domain) = self.domain.lock() {
                *domain = Some((Instant::now(), status.clone()));
            }
        }
        Some(status)
    }

    fn cached_domain_status(&self) -> Option<String> {
        let domain = self.domain.lock().ok()?;
        let (checked_at, status) = domain.as_ref()?;
        (checked_at.elapsed() < DOMAIN_STATUS_TTL).then(|| status.clone())
    }
}
