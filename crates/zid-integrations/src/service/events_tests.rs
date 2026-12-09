//! The stored event feed and its sequences.

use super::*;
use crate::traits::Integrations;
use crate::types::{EventType, IntegrationService, Scope};
use std::sync::Arc;
use zid_storage::EncryptedStorage;

fn service_record(filter: Vec<Uuid>, scopes: Vec<Scope>) -> IntegrationService {
    IntegrationService {
        service_id: Uuid::new_v4(),
        service_name: "feed test".to_string(),
        client_cert_fingerprint: [0; 32],
        namespace_filter: filter,
        scopes,
        webhook_config: None,
        created_at: 0,
        last_used_at: None,
        revoked: false,
        revoked_at: None,
    }
}

fn event(namespace_id: Uuid, event_type: EventType) -> RevocationEvent {
    RevocationEvent {
        event_id: Uuid::nil(),
        event_type,
        namespace_id,
        identity_id: Uuid::new_v4(),
        machine_id: None,
        session_id: None,
        sequence: 0,
        timestamp: 0,
        reason: "feed test".to_string(),
    }
}

fn integrations() -> Arc<IntegrationsService<EncryptedStorage>> {
    Arc::new(IntegrationsService::new(Arc::new(
        EncryptedStorage::open_test().unwrap(),
    )))
}

#[tokio::test]
async fn reads_after_a_sequence_in_order_and_filtered() {
    let service = integrations();
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    for _ in 0..3 {
        service
            .publish_event(event(a, EventType::MachineRevoked))
            .await
            .unwrap();
    }
    service
        .publish_event(event(a, EventType::SessionRevoked))
        .await
        .unwrap();
    service
        .publish_event(event(b, EventType::MachineRevoked))
        .await
        .unwrap();

    let all = service_record(
        vec![],
        vec![Scope::EventsMachineRevoked, Scope::EventsSessionRevoked],
    );
    let seqs = |events: Vec<RevocationEvent>| events.iter().map(|e| e.sequence).collect::<Vec<_>>();
    assert_eq!(
        seqs(service.events_after(&all, a, 0, 10).await.unwrap()),
        vec![1, 2, 3, 4]
    );
    assert_eq!(
        seqs(service.events_after(&all, a, 2, 10).await.unwrap()),
        vec![3, 4]
    );
    assert_eq!(
        seqs(service.events_after(&all, a, 0, 2).await.unwrap()),
        vec![1, 2]
    );
    assert_eq!(
        seqs(service.events_after(&all, b, 0, 10).await.unwrap()),
        vec![1]
    );

    let machines_only = service_record(vec![], vec![Scope::EventsMachineRevoked]);
    assert_eq!(
        seqs(
            service
                .events_after(&machines_only, a, 0, 10)
                .await
                .unwrap()
        ),
        vec![1, 2, 3]
    );
    let other_namespace = service_record(vec![b], vec![Scope::EventsMachineRevoked]);
    assert!(service
        .events_after(&other_namespace, a, 0, 10)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_publishers_get_distinct_sequences() {
    let service = integrations();
    let namespace = Uuid::new_v4();
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                service
                    .publish_event(event(namespace, EventType::MachineRevoked))
                    .await
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let all = service_record(vec![], vec![Scope::EventsMachineRevoked]);
    let seqs: Vec<u64> = service
        .events_after(&all, namespace, 0, 100)
        .await
        .unwrap()
        .iter()
        .map(|e| e.sequence)
        .collect();
    assert_eq!(seqs, (1..=12).collect::<Vec<u64>>());
}
