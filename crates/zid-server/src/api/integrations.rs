//! Endpoints for integration services, authenticated by API key
//! ([`IntegrationClient`]). Services are registered and their keys issued by
//! admins (`crate::api::admin`).
//!
//! Decision D4 of the one-service plan: polling
//! (`GET /v1/integrations/events`) is the contract; the SSE stream
//! (`crate::api::event_stream`) is a convenience over the same query.

use axum::{extract::Query, Json};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zid_integrations::RevocationEvent;

use crate::{error::ApiError, extractors::IntegrationClient, state::AppState};

/// Events per poll when the caller names no limit.
const DEFAULT_LIMIT: usize = 100;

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
