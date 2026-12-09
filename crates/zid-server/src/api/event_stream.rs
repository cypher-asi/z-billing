//! `GET /v1/events/stream`: Server-Sent Events over the stored event feed.
//!
//! Decision D4 of the one-service plan: polling
//! (`GET /v1/integrations/events`) is the contract; this stream is a
//! convenience over the same stored-event query. It polls storage, so it
//! works on any instance, and closes after `SSE_MAX_SECONDS` (default 240,
//! below the Vercel function limit) with a `retry` hint; clients reconnect
//! with `Last-Event-ID`.
//!
//! Invariants:
//! - The presented API key is checked again before every storage poll; a
//!   key that was rotated out or whose service was revoked closes the stream
//!   at its next poll (at most `STREAM_POLL` later, or once queued events
//!   are sent). A failed check of any kind closes it; clients reconnect.
//! - A service holds at most `SSE_MAX_STREAMS_PER_SERVICE` streams per
//!   instance ([`crate::stream_slots`]); one more is refused with 429.

use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
};
use futures::stream::{Stream, StreamExt};
use serde::Deserialize;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;
use zid_integrations::{IntegrationService, RevocationEvent};

use crate::stream_slots::StreamSlot;
use crate::{error::ApiError, extractors::IntegrationClient, state::AppState};

/// Events read per poll.
const POLL_LIMIT: usize = 100;
/// How often the stream polls storage for new events.
const STREAM_POLL: Duration = Duration::from_secs(2);
/// Default of `SSE_MAX_SECONDS`.
const DEFAULT_SSE_MAX_SECONDS: u64 = 240;
/// Reconnect delay suggested to stream clients.
const RECONNECT_HINT: Duration = Duration::from_secs(1);
/// `Retry-After` when a service has used up its streams.
const STREAM_CAP_RETRY_SECS: u64 = 30;

/// Query of `GET /v1/events/stream`.
#[derive(Debug, Deserialize)]
pub struct StreamQuery {
    pub namespace: Uuid,
    /// Start after this sequence; `Last-Event-ID` takes precedence.
    #[serde(default)]
    pub after: u64,
}

/// GET /v1/events/stream: Server-Sent Events of a namespace, resumable with
/// `Last-Event-ID` (the sequence), closed after `SSE_MAX_SECONDS` or when
/// the key stops authenticating.
pub async fn event_stream(
    State(state): State<Arc<AppState>>,
    client: IntegrationClient,
    headers: HeaderMap,
    Query(query): Query<StreamQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let after = headers
        .get("Last-Event-ID")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(query.after);
    let stream = open_stream(state, client, query.namespace, after)?;
    let events = futures::stream::unfold(stream, next_item).map(|item| Ok(to_sse(&item)));
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

/// Take a stream slot for the client's service and set up the stream.
fn open_stream(
    state: Arc<AppState>,
    client: IntegrationClient,
    namespace: Uuid,
    after: u64,
) -> Result<StreamState, ApiError> {
    let service_id = client.service.service_id;
    let slots = &state.event_stream_slots;
    let Some(slot) = slots.try_acquire(service_id) else {
        tracing::warn!(%service_id, "Event stream refused: stream cap reached");
        return Err(ApiError::RateLimited {
            retry_after_secs: STREAM_CAP_RETRY_SECS,
        });
    };
    let open_streams = slots.open_streams(service_id);
    tracing::info!(%service_id, %namespace, after, open_streams, "Event stream opened");
    Ok(StreamState {
        state,
        api_key: client.api_key,
        service: client.service,
        namespace,
        after,
        deadline: Instant::now() + Duration::from_secs(sse_max_seconds()),
        queue: VecDeque::new(),
        done: false,
        _slot: slot,
    })
}

fn sse_max_seconds() -> u64 {
    std::env::var("SSE_MAX_SECONDS")
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(DEFAULT_SSE_MAX_SECONDS)
}

struct StreamState {
    state: Arc<AppState>,
    api_key: String,
    service: IntegrationService,
    namespace: Uuid,
    after: u64,
    deadline: Instant,
    queue: VecDeque<RevocationEvent>,
    done: bool,
    /// Held for the stream's life; frees the service's slot when dropped.
    _slot: StreamSlot,
}

/// One message of the stream.
#[derive(Debug, PartialEq, Eq)]
enum StreamItem {
    Event(RevocationEvent),
    /// The last message: reconnect (with `Last-Event-ID`) soon.
    Closed,
}

fn to_sse(item: &StreamItem) -> Event {
    match item {
        StreamItem::Event(event) => {
            let data = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_string());
            Event::default()
                .id(event.sequence.to_string())
                .event(event.event_type.event_name())
                .data(data)
        }
        StreamItem::Closed => Event::default()
            .retry(RECONNECT_HINT)
            .comment("stream closed; reconnect with Last-Event-ID"),
    }
}

impl StreamState {
    fn close(mut self) -> Option<(StreamItem, StreamState)> {
        self.done = true;
        Some((StreamItem::Closed, self))
    }

    /// Recheck the key, then read new events into the queue; `true` when
    /// some arrived.
    async fn poll(&mut self) -> Result<bool, zid_integrations::Error> {
        let integrations = &self.state.integrations_service;
        self.service = integrations.authenticate_api_key(&self.api_key).await?;
        let events = integrations
            .events_after(&self.service, self.namespace, self.after, POLL_LIMIT)
            .await?;
        let found = !events.is_empty();
        self.queue.extend(events);
        Ok(found)
    }
}

/// Next message: a queued event, else poll storage until one arrives, the
/// key is refused or the stream's time is up.
async fn next_item(mut st: StreamState) -> Option<(StreamItem, StreamState)> {
    loop {
        if let Some(event) = st.queue.pop_front() {
            st.after = event.sequence;
            return Some((StreamItem::Event(event), st));
        }
        if st.done {
            return None;
        }
        let now = Instant::now();
        if now >= st.deadline {
            return st.close();
        }
        match st.poll().await {
            Ok(true) => {}
            Ok(false) => tokio::time::sleep(STREAM_POLL.min(st.deadline - now)).await,
            Err(error) => {
                let service_id = st.service.service_id;
                tracing::warn!(%service_id, %error, "Event stream key check or read failed; closing");
                return st.close();
            }
        }
    }
}

#[cfg(test)]
#[path = "event_stream_tests.rs"]
mod tests;
