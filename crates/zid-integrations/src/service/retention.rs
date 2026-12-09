//! Retention of stored events, delivery logs and dedup markers.
//!
//! Run from the cleanup cron with a deadline; each family is swept page by
//! page and work left when the deadline passes is picked up by the next run.

use crate::types::{DeliveryStatus, RevocationEvent, WebhookDeliveryLog};
use crate::Result;
use serde::Serialize;
use std::time::Instant;
use zid_storage::column_families::{
    CF_INTEGRATION_SERVICES_BY_CERT, CF_PROCESSED_EVENT_IDS, CF_REVOCATION_EVENTS,
    CF_WEBHOOK_DELIVERY_LOG,
};
use zid_storage::sweep::sweep;
use zid_storage::Storage;

use super::IntegrationsService;

/// What one [`IntegrationsService::cleanup_expired`] run removed.
#[derive(Debug, Clone, Default, Serialize)]
pub struct IntegrationsCleanupStats {
    /// Finished webhook delivery logs removed.
    pub webhook_logs_removed: usize,
    /// Stored revocation events removed.
    pub events_removed: usize,
    /// Event dedup markers removed.
    pub processed_event_ids_removed: usize,
    /// `false` when the deadline stopped the run before every family was done.
    pub complete: bool,
}

impl<S: Storage + 'static> IntegrationsService<S> {
    /// Remove events, dedup markers and finished delivery logs older than
    /// `retention_secs` at `now`, stopping at `deadline`. Pending and
    /// retrying deliveries are kept whatever their age.
    pub async fn cleanup_expired(
        &self,
        now: u64,
        deadline: Instant,
        retention_secs: u64,
    ) -> Result<IntegrationsCleanupStats> {
        let old = |at: u64| at.saturating_add(retention_secs) <= now;
        let logs = sweep(
            &*self.storage,
            CF_WEBHOOK_DELIVERY_LOG,
            deadline,
            |_, log: &WebhookDeliveryLog| {
                (is_finished(log) && old(finished_at(log))).then(Vec::new)
            },
        )
        .await?;
        let events = sweep(
            &*self.storage,
            CF_REVOCATION_EVENTS,
            deadline,
            |_, event: &RevocationEvent| old(event.timestamp).then(Vec::new),
        )
        .await?;
        let processed = sweep(
            &*self.storage,
            CF_PROCESSED_EVENT_IDS,
            deadline,
            |_, processed_at: &u64| old(*processed_at).then(Vec::new),
        )
        .await?;
        // Certificate fingerprints of the mTLS era are no longer used.
        let legacy = sweep(
            &*self.storage,
            CF_INTEGRATION_SERVICES_BY_CERT,
            deadline,
            |_, _: &[u8; 16]| Some(Vec::new()),
        )
        .await?;
        Ok(IntegrationsCleanupStats {
            webhook_logs_removed: logs.removed,
            events_removed: events.removed,
            processed_event_ids_removed: processed.removed,
            complete: logs.complete && events.complete && processed.complete && legacy.complete,
        })
    }
}

/// Deliveries that will not be attempted again.
fn is_finished(log: &WebhookDeliveryLog) -> bool {
    matches!(
        log.status,
        DeliveryStatus::Success | DeliveryStatus::ClientError | DeliveryStatus::Abandoned
    )
}

fn finished_at(log: &WebhookDeliveryLog) -> u64 {
    log.abandoned_at.unwrap_or(log.attempted_at)
}
