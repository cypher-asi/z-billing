//! The stored event feed: per-namespace sequences and reads after a
//! sequence, the one query behind both polling and the bounded SSE stream.
//!
//! Key layout of `revocation_events`: a `Vec<u8>` of `namespace_id (16) ||
//! sequence (u64 BE)`, which bincode stores behind its 8-byte length word.
//! Events of one namespace therefore sort by sequence, and a namespace's
//! events share the prefix `(24u64 length word, namespace_id)`.

use crate::types::{IntegrationService, RevocationEvent};
use crate::{Error, Result};
use uuid::Uuid;
use zid_storage::column_families::{CF_EVENT_SEQUENCES, CF_REVOCATION_EVENTS};
use zid_storage::sweep::key_bytes;
use zid_storage::traits::BatchExt;
use zid_storage::{Storage, StorageError};

use super::{has_event_scope, should_deliver_event, IntegrationsService};

/// Most events one read returns.
pub const MAX_EVENTS_PAGE: usize = 500;

/// Byte length of an event key after bincode's length word.
const EVENT_KEY_LEN: u64 = 24;

/// Attempts at storing an event under the next sequence before giving up;
/// each failed attempt means another publisher took that sequence first.
const SEQUENCE_ATTEMPTS: usize = 32;

/// Storage key of the event `sequence` in `namespace_id`.
pub(crate) fn event_key(namespace_id: Uuid, sequence: u64) -> Vec<u8> {
    let mut key = Vec::with_capacity(EVENT_KEY_LEN as usize);
    key.extend_from_slice(namespace_id.as_bytes());
    key.extend_from_slice(&sequence.to_be_bytes());
    key
}

impl<S: Storage + 'static> IntegrationsService<S> {
    /// Store `event` under the next sequence of its namespace, setting
    /// `event.sequence`.
    ///
    /// The event row and the namespace counter are written in one batch,
    /// and the event row is insert-if-absent: of two publishers that read
    /// the same counter, one commits and the other gets `AlreadyExists` and
    /// retries from the new counter. So event N+1 is only ever committed
    /// after the counter reads N, which happens once event N is committed:
    /// a reader that sees N+1 also sees N, and a poller advancing its
    /// cursor never skips an event.
    ///
    /// Assumes a slot is not freed while a publisher is between reading the
    /// counter and committing; retention removes only events older than its
    /// window (days), far longer than one publish.
    pub(crate) async fn append_event(&self, event: &mut RevocationEvent) -> Result<()> {
        let namespace_id = event.namespace_id;
        for _ in 0..SEQUENCE_ATTEMPTS {
            let current: Option<u64> = self.storage.get(CF_EVENT_SEQUENCES, &namespace_id).await?;
            event.sequence = current
                .unwrap_or(0)
                .checked_add(1)
                .ok_or(Error::SequenceGenerationFailed)?;
            let mut batch = self.storage.batch();
            batch.insert(
                CF_REVOCATION_EVENTS,
                &event_key(namespace_id, event.sequence),
                &*event,
            )?;
            batch.put(CF_EVENT_SEQUENCES, &namespace_id, &event.sequence)?;
            match batch.commit().await {
                Ok(()) => return Ok(()),
                Err(StorageError::AlreadyExists) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::SequenceGenerationFailed)
    }

    /// Events of `namespace_id` after `after` that `service` may receive, in
    /// sequence order, at most `limit` (capped at [`MAX_EVENTS_PAGE`]).
    pub async fn events_after(
        &self,
        service: &IntegrationService,
        namespace_id: Uuid,
        after: u64,
        limit: usize,
    ) -> Result<Vec<RevocationEvent>> {
        let limit = limit.clamp(1, MAX_EVENTS_PAGE);
        if !service.namespace_filter.is_empty() && !service.namespace_filter.contains(&namespace_id)
        {
            return Ok(Vec::new());
        }
        let prefix = (EVENT_KEY_LEN, *namespace_id.as_bytes());
        let mut cursor = Some(key_bytes(&event_key(namespace_id, after))?);
        let mut events = Vec::new();
        while events.len() < limit {
            let page = self
                .storage
                .scan_page::<_, RevocationEvent>(
                    CF_REVOCATION_EVENTS,
                    &prefix,
                    cursor.as_deref(),
                    limit,
                )
                .await?;
            events.extend(
                page.entries
                    .into_iter()
                    .map(|(_, event)| event)
                    .filter(|event| visible_to(service, event)),
            );
            match page.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        events.truncate(limit);
        Ok(events)
    }
}

/// Whether `service` may see `event`: its namespace filter and scopes.
fn visible_to(service: &IntegrationService, event: &RevocationEvent) -> bool {
    should_deliver_event(service, event) && has_event_scope(service, event.event_type)
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
