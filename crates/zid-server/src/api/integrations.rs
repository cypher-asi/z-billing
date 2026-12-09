//! Endpoints for integration services, authenticated by API key
//! ([`IntegrationClient`]). Services are registered and their keys issued by
//! admins (`crate::api::admin`).
//!
//! Decision D4 of the one-service plan: polling
//! (`GET /v1/integrations/events`) is the contract; the SSE stream is a
//! convenience over the same stored-event query. It polls storage, so it
//! works on any instance, and closes after `SSE_MAX_SECONDS` (default 240,
//! below the Vercel function limit) with a `retry` hint; clients reconnect
//! with `Last-Event-ID`.

use axum::{
    extract::Query,
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
    Json,
};
use futures::stream::Stream;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;
use zid_integrations::{IntegrationService, RevocationEvent};

use crate::{error::ApiError, extractors::IntegrationClient, state::AppState};

/// Events per poll when the caller names no limit.
const DEFAULT_LIMIT: usize = 100;
/// How often the stream polls storage for new events.
const STREAM_POLL: Duration = Duration::from_secs(2);
/// Default of `SSE_MAX_SECONDS`.
const DEFAULT_SSE_MAX_SECONDS: u64 = 240;
/// Reconnect delay suggested to stream clients.
const RECONNECT_HINT: Duration = Duration::from_secs(1);

/// Query of `GET /v1/integrations/events`.
#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    /// Namespace whose events to read (sequences are per namespace).
    pub namespace: Uuid,
    /// Return events with a sequence above this (default 0: from the start).
    #[serde(default)]
    pub after: u64,
    /// At most this many events (default 100, max 500).
    pub limit: Option<usize>,
}

/// A page of events.
#[derive(Debug, Serialize)]
pub struct EventsPage {
    pub events: Vec<RevocationEvent>,
    /// Pass as `after` to continue.
    pub next_after: u64,
}

/// GET /v1/integrations/events: stored events of a namespace after a
/// sequence, filtered by the service's namespace filter and scopes.
pub async fn poll_events(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    client: IntegrationClient,
    Query(query): Query<EventsQuery>,
) -> Result<Json<EventsPage>, ApiError> {
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    let events = state
        .integrations_service
        .events_after(&client.service, query.namespace, query.after, limit)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("reading events: {e}")))?;
    let next_after = events.last().map_or(query.after, |event| event.sequence);
    Ok(Json(EventsPage { events, next_after }))
}

/// Query of `GET /v1/events/stream`.
#[derive(Debug, Deserialize)]
pub struct StreamQuery {
    pub namespace: Uuid,
    /// Start after this sequence; `Last-Event-ID` takes precedence.
    #[serde(default)]
    pub after: u64,
}

/// GET /v1/events/stream: Server-Sent Events of a namespace, resumable with
/// `Last-Event-ID` (the sequence), closed after `SSE_MAX_SECONDS`.
pub async fn event_stream(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    client: IntegrationClient,
    headers: HeaderMap,
    Query(query): Query<StreamQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let after = headers
        .get("Last-Event-ID")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(query.after);
    tracing::info!(service_id = %client.service.service_id, namespace = %query.namespace, after, "Event stream opened");
    let stream = StreamState {
        state,
        service: client.service,
        namespace: query.namespace,
        after,
        deadline: Instant::now() + Duration::from_secs(sse_max_seconds()),
        queue: VecDeque::new(),
        done: false,
    };
    Sse::new(futures::stream::unfold(stream, next_event)).keep_alive(KeepAlive::default())
}

fn sse_max_seconds() -> u64 {
    std::env::var("SSE_MAX_SECONDS")
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(DEFAULT_SSE_MAX_SECONDS)
}

struct StreamState {
    state: Arc<AppState>,
    service: IntegrationService,
    namespace: Uuid,
    after: u64,
    deadline: Instant,
    queue: VecDeque<RevocationEvent>,
    done: bool,
}

fn to_sse(event: &RevocationEvent) -> Event {
    let data = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_string());
    Event::default()
        .id(event.sequence.to_string())
        .event(event.event_type.event_name())
        .data(data)
}

/// The last message of a stream: reconnect (with `Last-Event-ID`) soon.
fn closing() -> Event {
    Event::default()
        .retry(RECONNECT_HINT)
        .comment("stream closed; reconnect with Last-Event-ID")
}

/// Next message: a queued event, else poll storage until one arrives or the
/// stream's time is up.
async fn next_event(mut st: StreamState) -> Option<(Result<Event, Infallible>, StreamState)> {
    loop {
        if let Some(event) = st.queue.pop_front() {
            st.after = event.sequence;
            return Some((Ok(to_sse(&event)), st));
        }
        if st.done {
            return None;
        }
        let now = Instant::now();
        if now >= st.deadline {
            st.done = true;
            return Some((Ok(closing()), st));
        }
        let read = st
            .state
            .integrations_service
            .events_after(&st.service, st.namespace, st.after, DEFAULT_LIMIT)
            .await;
        match read {
            Ok(events) if !events.is_empty() => st.queue.extend(events),
            Ok(_) => tokio::time::sleep(STREAM_POLL.min(st.deadline - now)).await,
            Err(error) => {
                tracing::warn!(%error, "Event stream read failed; closing");
                st.done = true;
                return Some((Ok(closing()), st));
            }
        }
    }
}
