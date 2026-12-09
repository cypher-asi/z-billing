//! The event stream closes on a refused key and is capped per service.

use super::*;
use crate::config::{Config, StorageConfig};
use crate::stream_slots::StreamSlots;
use std::net::SocketAddr;
use zid_integrations::{EventType, Integrations, RegisterServiceRequest, Scope};

fn config() -> Config {
    let address = SocketAddr::from(([127, 0, 0, 1], 0));
    crate::embedded_config(address, [7; 32], StorageConfig::Memory)
}

/// App state whose streams are capped at `max_streams` per service, with
/// one registered service and its key.
async fn app_with_service(max_streams: usize) -> (Arc<AppState>, IntegrationClient) {
    let mut state = AppState::new(config()).await.unwrap();
    state.event_stream_slots = Arc::new(StreamSlots::new(max_streams));
    let integrations = &state.integrations_service;
    let request = RegisterServiceRequest {
        service_name: "stream test".to_string(),
        namespace_filter: vec![],
        all_namespaces: true,
        scopes: vec![Scope::EventsMachineRevoked],
        webhook_config: None,
    };
    let service_id = integrations.register_service(request).await.unwrap();
    let api_key = integrations.issue_api_key(service_id, 0).await.unwrap();
    let service = integrations.authenticate_api_key(&api_key).await.unwrap();
    (Arc::new(state), IntegrationClient { service, api_key })
}

fn client_of(client: &IntegrationClient) -> IntegrationClient {
    IntegrationClient {
        service: client.service.clone(),
        api_key: client.api_key.clone(),
    }
}

async fn publish(state: &AppState, namespace_id: Uuid) {
    let event = RevocationEvent {
        event_id: Uuid::nil(),
        event_type: EventType::MachineRevoked,
        namespace_id,
        identity_id: Uuid::new_v4(),
        machine_id: Some(Uuid::new_v4()),
        session_id: None,
        sequence: 0,
        timestamp: 0,
        reason: "stream test".to_string(),
    };
    state
        .integrations_service
        .publish_event(event)
        .await
        .unwrap();
}

/// Open a stream, read one event (the key is valid), apply `refuse_key`,
/// publish another event and expect the stream to close instead of
/// sending it.
async fn assert_stream_closes_after(refuse_key: impl AsyncFnOnce(&AppState, &IntegrationClient)) {
    let (state, client) = app_with_service(5).await;
    let namespace = Uuid::new_v4();
    publish(&state, namespace).await;
    let stream = open_stream(Arc::clone(&state), client_of(&client), namespace, 0).unwrap();

    let (first, stream) = next_item(stream).await.unwrap();
    assert!(matches!(first, StreamItem::Event(ref event) if event.sequence == 1));

    refuse_key(&state, &client).await;
    publish(&state, namespace).await;
    let (last, stream) = next_item(stream).await.unwrap();
    assert_eq!(last, StreamItem::Closed, "event 2 is not sent");
    assert!(next_item(stream).await.is_none(), "stream ended");
    let service_id = client.service.service_id;
    assert_eq!(state.event_stream_slots.open_streams(service_id), 0);
}

#[tokio::test]
async fn revoking_the_service_closes_an_open_stream() {
    assert_stream_closes_after(async |state: &AppState, client: &IntegrationClient| {
        let service_id = client.service.service_id;
        state
            .integrations_service
            .revoke_service(service_id)
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn rotating_the_key_out_closes_an_open_stream() {
    assert_stream_closes_after(async |state: &AppState, client: &IntegrationClient| {
        let service_id = client.service.service_id;
        let integrations = &state.integrations_service;
        integrations.issue_api_key(service_id, 0).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn streams_per_service_are_capped() {
    let (state, client) = app_with_service(2).await;
    let namespace = Uuid::new_v4();
    let open =
        |state: &Arc<AppState>| open_stream(Arc::clone(state), client_of(&client), namespace, 0);

    let first = open(&state).unwrap();
    let _second = open(&state).unwrap();
    assert!(matches!(
        open(&state),
        Err(ApiError::RateLimited { retry_after_secs }) if retry_after_secs == STREAM_CAP_RETRY_SECS
    ));

    drop(first);
    assert!(open(&state).is_ok(), "a closed stream frees its slot");
}
