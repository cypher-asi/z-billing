//! Webhooks through a storage outbox, drained by cron.
//!
//! Publishing an event writes one outbox row per subscribed service and
//! nothing else: delivery never runs inside the request that caused the
//! event (a slow receiver must not slow a revocation, and serverless hosts
//! do not run work after the response). [`IntegrationsService::drain_webhooks`]
//! delivers due rows; `/cron/webhooks` calls it every minute on Vercel and the
//! in-process loop calls it elsewhere.
//!
//! Invariants:
//! - A row is claimed by compare-and-swap (setting a lease) before delivery,
//!   so two concurrent drains never deliver the same row twice; a drain that
//!   dies mid-delivery leaves a lease that expires, and the row is retried
//!   (at-least-once delivery; receivers dedupe on `X-ZeroAuth-Event-Id`).
//! - The outcome is applied in one batch: the row is removed, and re-queued
//!   under its next due time when the attempt should be retried.

use crate::types::*;
use crate::webhook::{calculate_retry_delay, deliver_webhook, should_abandon_webhook};
use crate::webhook_target::check_webhook_url;
use crate::{Error, Result};
use std::time::{Duration, Instant};
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_storage::traits::BatchExt;
use zid_storage::{column_families::*, Storage};

use super::{has_event_scope, should_deliver_event, IntegrationsService};

/// How long a claimed row stays with the drain that claimed it; above the
/// delivery timeout.
const LEASE_SECS: u64 = 120;
/// Rows read per page while draining.
const DRAIN_PAGE: usize = 50;

/// Outbox key of `entry`.
fn outbox_key(due_at: u64, service_id: Uuid, event_id: Uuid) -> ([u8; 8], Uuid, Uuid) {
    (due_at.to_be_bytes(), service_id, event_id)
}

/// What one drain did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct DrainReport {
    /// Deliveries the receiver accepted (2xx).
    pub delivered: usize,
    /// Deliveries refused with 4xx; not retried.
    pub client_errors: usize,
    /// Failed deliveries queued again with backoff.
    pub retried: usize,
    /// Deliveries given up (too many attempts or too old, or the service no
    /// longer takes webhooks).
    pub abandoned: usize,
    /// `false` when the budget or `max` stopped the drain with rows still due.
    pub complete: bool,
}

/// Refuse webhook URLs other than `https://` to a public host, except
/// `http(s)://` to a loopback host when `allow_http_loopback` (local
/// proofs). IP literals in private, loopback, link-local, ULA or metadata
/// ranges and private host names are refused; names are resolved and
/// checked again at every delivery.
pub fn validate_webhook_url(url: &str, allow_http_loopback: bool) -> Result<()> {
    check_webhook_url(url, allow_http_loopback).map(|_| ())
}

impl<S: Storage + 'static> IntegrationsService<S> {
    /// Queue `event` for every service whose enabled webhook, namespace
    /// filter and scopes take it.
    pub(crate) async fn enqueue_webhooks(&self, event: &RevocationEvent) -> Result<()> {
        let now = current_timestamp();
        let mut batch = self.storage.batch();
        let mut queued = 0;
        for service in self.list_all_services().await? {
            let enabled = service.webhook_config.as_ref().is_some_and(|c| c.enabled);
            if service.revoked
                || !enabled
                || !should_deliver_event(&service, event)
                || !has_event_scope(&service, event.event_type)
            {
                continue;
            }
            let entry = OutboxEntry {
                due_at: now,
                service_id: service.service_id,
                event: event.clone(),
                attempt: 0,
                first_queued_at: now,
                lease_until: None,
            };
            let key = outbox_key(now, service.service_id, event.event_id);
            batch.put(CF_WEBHOOK_OUTBOX, &key, &entry)?;
            queued += 1;
        }
        if queued == 0 {
            batch.rollback();
            return Ok(());
        }
        batch.commit().await?;
        tracing::debug!(event_id = %event.event_id, queued, "Queued webhook deliveries");
        Ok(())
    }

    /// Deliver due outbox rows until none is due, `budget` has passed or
    /// `max` rows were attempted.
    pub async fn drain_webhooks(&self, budget: Duration, max: usize) -> Result<DrainReport> {
        self.drain_webhooks_at(current_timestamp(), budget, max)
            .await
    }

    /// [`Self::drain_webhooks`] with the clock read once at `now` (Unix
    /// seconds). Every attempt of this drain is signed with `now`, at most
    /// `budget` before it is sent, well inside the receivers' tolerance.
    pub(crate) async fn drain_webhooks_at(
        &self,
        now: u64,
        budget: Duration,
        max: usize,
    ) -> Result<DrainReport> {
        let deadline = Instant::now() + budget;
        let mut report = DrainReport::default();
        let mut attempted = 0;
        let mut after: Option<Vec<u8>> = None;
        loop {
            let page = self
                .storage
                .scan_page::<(), OutboxEntry>(CF_WEBHOOK_OUTBOX, &(), after.as_deref(), DRAIN_PAGE)
                .await?;
            for (_, entry) in page.entries {
                if entry.due_at > now {
                    report.complete = true;
                    return Ok(report);
                }
                if attempted >= max || Instant::now() >= deadline {
                    return Ok(report);
                }
                if let Some(leased) = self.claim(&entry, now).await? {
                    attempted += 1;
                    self.attempt(leased, now, &mut report).await?;
                }
            }
            match page.next {
                Some(next) => after = Some(next),
                None => {
                    report.complete = true;
                    return Ok(report);
                }
            }
        }
    }

    /// Take `entry` for this drain; `None` if another drain holds or took it.
    async fn claim(&self, entry: &OutboxEntry, now: u64) -> Result<Option<OutboxEntry>> {
        if entry.lease_until.is_some_and(|until| until > now) {
            return Ok(None);
        }
        let mut leased = entry.clone();
        leased.lease_until = Some(now + LEASE_SECS);
        let key = outbox_key(entry.due_at, entry.service_id, entry.event.event_id);
        let claimed = self
            .storage
            .compare_and_swap_entry(CF_WEBHOOK_OUTBOX, &key, Some(entry), Some(&leased))
            .await?;
        Ok(claimed.then_some(leased))
    }

    /// Deliver one claimed entry and apply the outcome.
    async fn attempt(&self, entry: OutboxEntry, now: u64, report: &mut DrainReport) -> Result<()> {
        let attempt = entry.attempt + 1;
        let config = self
            .service_record_or_none(entry.service_id)
            .await?
            .filter(|service| !service.revoked)
            .and_then(|service| service.webhook_config)
            .filter(|config| config.enabled);
        let status = match &config {
            Some(config) => {
                let allow_loopback = self.allow_http_loopback_webhooks;
                match deliver_webhook(&entry.event, config, allow_loopback, now).await {
                    Ok(status) => status,
                    // The target is forbidden: retrying cannot help.
                    Err(error @ Error::InvalidWebhookUrl(_)) => {
                        tracing::warn!(service_id = %entry.service_id, %error, "Webhook target refused");
                        DeliveryStatus::ClientError
                    }
                    Err(error) => {
                        tracing::warn!(service_id = %entry.service_id, %error, "Webhook delivery failed");
                        DeliveryStatus::ServerError
                    }
                }
            }
            None => DeliveryStatus::Abandoned,
        };
        let final_status = match status {
            DeliveryStatus::ServerError
                if !should_abandon_webhook(attempt, entry.first_queued_at, now) =>
            {
                DeliveryStatus::Retrying
            }
            DeliveryStatus::ServerError => DeliveryStatus::Abandoned,
            other => other,
        };
        self.apply_outcome(entry, attempt, final_status, now)
            .await?;
        match final_status {
            DeliveryStatus::Success => report.delivered += 1,
            DeliveryStatus::ClientError => report.client_errors += 1,
            DeliveryStatus::Retrying => report.retried += 1,
            _ => report.abandoned += 1,
        }
        Ok(())
    }

    /// Remove the row, re-queue it when retrying, and log the attempt.
    async fn apply_outcome(
        &self,
        entry: OutboxEntry,
        attempt: u32,
        status: DeliveryStatus,
        now: u64,
    ) -> Result<()> {
        let (service_id, event_id) = (entry.service_id, entry.event.event_id);
        let mut batch = self.storage.batch();
        batch.delete(
            CF_WEBHOOK_OUTBOX,
            &outbox_key(entry.due_at, service_id, event_id),
        )?;
        let next_attempt_at =
            (status == DeliveryStatus::Retrying).then(|| now + calculate_retry_delay(attempt));
        if let Some(due_at) = next_attempt_at {
            let retry = OutboxEntry {
                due_at,
                attempt,
                lease_until: None,
                ..entry
            };
            batch.put(
                CF_WEBHOOK_OUTBOX,
                &outbox_key(due_at, service_id, event_id),
                &retry,
            )?;
        }
        let log = WebhookDeliveryLog {
            delivery_id: Uuid::new_v4(),
            service_id,
            event_id,
            attempt,
            status,
            attempted_at: now,
            next_attempt_at,
            abandoned_at: (status == DeliveryStatus::Abandoned).then_some(now),
            http_status: None,
            error_message: None,
        };
        batch.put(CF_WEBHOOK_DELIVERY_LOG, &(service_id, event_id), &log)?;
        batch.commit().await?;
        Ok(())
    }

    async fn service_record_or_none(&self, service_id: Uuid) -> Result<Option<IntegrationService>> {
        Ok(self
            .storage
            .get(CF_INTEGRATION_SERVICES, &service_id.as_bytes())
            .await?)
    }

    /// Apply a 30-day retention ([`Self::cleanup_expired`]) to delivery logs,
    /// events and dedup markers; returns the number of delivery logs removed.
    pub async fn cleanup_old_webhooks(&self) -> Result<usize> {
        const RETENTION_SECS: u64 = 30 * 24 * 3600;
        let deadline = Instant::now() + Duration::from_secs(50);
        let stats = self
            .cleanup_expired(current_timestamp(), deadline, RETENTION_SECS)
            .await?;
        Ok(stats.webhook_logs_removed)
    }

    /// Outbox rows waiting for delivery (for monitoring).
    pub async fn get_webhook_queue_size(&self) -> Result<usize> {
        let rows: Vec<(Vec<u8>, OutboxEntry)> = self.storage.scan_all(CF_WEBHOOK_OUTBOX).await?;
        Ok(rows.len())
    }
}

#[cfg(test)]
#[path = "webhooks_tests.rs"]
mod tests;
