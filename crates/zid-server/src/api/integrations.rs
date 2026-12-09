//! Endpoints for integration services, authenticated by API key
//! ([`IntegrationClient`]). Services are registered and their keys issued by
//! admins (`crate::api::admin`).

use axum::response::sse::{Event, KeepAlive, Sse};
use futures::stream::Stream;
use serde::Deserialize;
use std::convert::Infallible;
use tokio_stream::StreamExt;

use crate::{error::ApiError, extractors::IntegrationClient};

/// GET /v1/events/stream
///
/// Subscribe to revocation events via Server-Sent Events, authenticated by
/// the service's API key.
///
/// Query parameters:
/// - `last_sequence`: (optional) last sequence number received (for backfill)
pub async fn event_stream(
    client: IntegrationClient,
    axum::extract::Query(_params): axum::extract::Query<EventStreamParams>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    tracing::info!(service_id = %client.service.service_id, "Event stream opened");

    // The stream is not wired to stored events yet; it stays open with
    // keep-alives until the client disconnects.
    let (tx, rx) = tokio::sync::mpsc::channel::<zid_integrations::RevocationEvent>(100);
    tokio::spawn(async move {
        let _tx = tx;
        tokio::time::sleep(tokio::time::Duration::from_secs(3600)).await;
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx).map(|revocation_event| {
        let event_json =
            serde_json::to_string(&revocation_event).unwrap_or_else(|_| "{}".to_string());
        Ok(Event::default()
            .id(revocation_event.sequence.to_string())
            .event(revocation_event.event_type.event_name())
            .data(event_json))
    });

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Debug, Deserialize)]
pub struct EventStreamParams {
    #[allow(dead_code)] // Reserved for resume/backfill support.
    pub last_sequence: Option<u64>,
}
