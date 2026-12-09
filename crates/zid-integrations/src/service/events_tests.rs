//! The stored event feed and its sequences.

use super::*;
use crate::traits::Integrations;
use crate::types::{EventType, IntegrationService, Scope, ALL_NAMESPACES};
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
        vec![ALL_NAMESPACES],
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

    let machines_only = service_record(vec![ALL_NAMESPACES], vec![Scope::EventsMachineRevoked]);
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
    let legacy_empty_filter = service_record(vec![], vec![Scope::EventsMachineRevoked]);
    assert!(
        service
            .events_after(&legacy_empty_filter, a, 0, 10)
            .await
            .unwrap()
            .is_empty(),
        "an empty filter reads no namespace"
    );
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
    let all = service_record(vec![ALL_NAMESPACES], vec![Scope::EventsMachineRevoked]);
    let seqs: Vec<u64> = service
        .events_after(&all, namespace, 0, 100)
        .await
        .unwrap()
        .iter()
        .map(|e| e.sequence)
        .collect();
    assert_eq!(seqs, (1..=12).collect::<Vec<u64>>());
}

/// Pauses the first write into the event feed until released, so a test
/// can finish another publish in between.
struct GatedBackend {
    inner: zid_storage::MemoryBackend,
    gate: std::sync::Mutex<Option<Gate>>,
}

struct Gate {
    reached: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}

impl GatedBackend {
    async fn pause_once(&self, cf: &str) {
        if cf != zid_storage::CF_REVOCATION_EVENTS {
            return;
        }
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.reached.send(()).unwrap();
            gate.release.await.unwrap();
        }
    }
}

#[async_trait::async_trait]
impl zid_storage::KvBackend for GatedBackend {
    async fn get(&self, cf: &str, key: &[u8]) -> zid_storage::Result<Option<Vec<u8>>> {
        self.inner.get(cf, key).await
    }
    async fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> zid_storage::Result<()> {
        self.pause_once(cf).await;
        self.inner.put(cf, key, value).await
    }
    async fn put_if_absent(&self, cf: &str, key: &[u8], value: &[u8]) -> zid_storage::Result<bool> {
        self.pause_once(cf).await;
        self.inner.put_if_absent(cf, key, value).await
    }
    async fn compare_and_swap(
        &self,
        cf: &str,
        key: &[u8],
        expected: Option<&[u8]>,
        new: Option<&[u8]>,
    ) -> zid_storage::Result<bool> {
        self.pause_once(cf).await;
        self.inner.compare_and_swap(cf, key, expected, new).await
    }
    async fn delete(&self, cf: &str, key: &[u8]) -> zid_storage::Result<()> {
        self.inner.delete(cf, key).await
    }
    async fn exists(&self, cf: &str, key: &[u8]) -> zid_storage::Result<bool> {
        self.inner.exists(cf, key).await
    }
    async fn scan_prefix(
        &self,
        cf: &str,
        prefix: &[u8],
    ) -> zid_storage::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.inner.scan_prefix(cf, prefix).await
    }
    async fn scan_prefix_page(
        &self,
        cf: &str,
        prefix: &[u8],
        start_after: Option<&[u8]>,
        limit: usize,
    ) -> zid_storage::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.inner
            .scan_prefix_page(cf, prefix, start_after, limit)
            .await
    }
    async fn write_batch(&self, ops: Vec<zid_storage::BatchOp>) -> zid_storage::Result<()> {
        for op in &ops {
            let (zid_storage::BatchOp::Put { cf, .. }
            | zid_storage::BatchOp::Insert { cf, .. }
            | zid_storage::BatchOp::Delete { cf, .. }) = op;
            self.pause_once(cf).await;
        }
        self.inner.write_batch(ops).await
    }
}

/// A poller that follows its cursor, as an integration does.
struct Poller {
    cursor: u64,
    seen: Vec<Uuid>,
}

impl Poller {
    async fn poll(&mut self, service: &IntegrationsService<EncryptedStorage>, namespace: Uuid) {
        let reader = service_record(vec![ALL_NAMESPACES], vec![Scope::EventsMachineRevoked]);
        let events = service
            .events_after(&reader, namespace, self.cursor, 100)
            .await
            .unwrap();
        for event in events {
            self.cursor = event.sequence;
            self.seen.push(event.event_id);
        }
    }
}

#[tokio::test]
async fn a_publish_that_finishes_late_is_not_skipped_by_a_poller() {
    let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let backend = GatedBackend {
        inner: zid_storage::MemoryBackend::new(),
        gate: std::sync::Mutex::new(Some(Gate {
            reached: reached_tx,
            release: release_rx,
        })),
    };
    let cipher = zid_storage::StorageCipher::from_master_key(&[9; 32]).unwrap();
    let storage = EncryptedStorage::new(Arc::new(backend), cipher);
    let service = Arc::new(IntegrationsService::new(Arc::new(storage)));
    let namespace = Uuid::new_v4();
    let (slow, fast) = (
        event(namespace, EventType::MachineRevoked),
        event(namespace, EventType::MachineRevoked),
    );
    let (slow_id, fast_id) = (Uuid::new_v4(), Uuid::new_v4());
    let slow = RevocationEvent {
        event_id: slow_id,
        ..slow
    };
    let fast = RevocationEvent {
        event_id: fast_id,
        ..fast
    };

    let publisher = Arc::clone(&service);
    let slow_publish = tokio::spawn(async move { publisher.publish_event(slow).await });
    reached_rx.await.unwrap();
    service.publish_event(fast).await.unwrap();
    let mut poller = Poller {
        cursor: 0,
        seen: Vec::new(),
    };
    poller.poll(&service, namespace).await;
    release_tx.send(()).unwrap();
    slow_publish.await.unwrap().unwrap();
    poller.poll(&service, namespace).await;

    poller.seen.sort();
    let mut expected = vec![slow_id, fast_id];
    expected.sort();
    assert_eq!(
        poller.seen, expected,
        "every published event reaches the poller"
    );
}
