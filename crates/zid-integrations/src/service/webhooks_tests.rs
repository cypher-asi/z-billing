//! Outbox and drain, against a local HTTP sink.

use super::*;
use crate::traits::Integrations;
use crate::types::{EventType, RegisterServiceRequest, Scope, WebhookConfig};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zid_storage::EncryptedStorage;

/// A webhook receiver answering every request with `status`; counts them.
async fn sink(status: u16) -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let counter = Arc::clone(&counter);
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 16 * 1024];
                let _ = socket.read(&mut buffer).await;
                counter.fetch_add(1, Ordering::SeqCst);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    (url, hits)
}

async fn with_webhook(url: &str) -> (Arc<IntegrationsService<EncryptedStorage>>, Uuid) {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let service = Arc::new(IntegrationsService::new(storage).with_http_loopback_webhooks(true));
    let request = RegisterServiceRequest {
        service_name: "outbox test".to_string(),
        namespace_filter: vec![],
        scopes: vec![Scope::EventsMachineRevoked],
        webhook_config: Some(WebhookConfig {
            url: url.to_string(),
            secret: [7; 32],
            enabled: true,
        }),
    };
    let service_id = service.register_service(request).await.unwrap();
    (service, service_id)
}

async fn publish(service: &IntegrationsService<EncryptedStorage>) {
    let event = RevocationEvent {
        event_id: Uuid::nil(),
        event_type: EventType::MachineRevoked,
        namespace_id: Uuid::new_v4(),
        identity_id: Uuid::new_v4(),
        machine_id: Some(Uuid::new_v4()),
        session_id: None,
        sequence: 0,
        timestamp: 0,
        reason: "outbox test".to_string(),
    };
    service.publish_event(event).await.unwrap();
}

const BUDGET: Duration = Duration::from_secs(20);

#[tokio::test]
async fn publishing_queues_and_the_drain_delivers_once() {
    let (url, hits) = sink(200).await;
    let (service, _) = with_webhook(&url).await;
    publish(&service).await;
    assert_eq!(hits.load(Ordering::SeqCst), 0, "no inline delivery");
    assert_eq!(service.get_webhook_queue_size().await.unwrap(), 1);

    let report = service.drain_webhooks(BUDGET, 10).await.unwrap();
    assert_eq!((report.delivered, report.complete), (1, true));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(service.get_webhook_queue_size().await.unwrap(), 0);
    let again = service.drain_webhooks(BUDGET, 10).await.unwrap();
    assert_eq!(
        again,
        DrainReport {
            complete: true,
            ..DrainReport::default()
        }
    );
}

#[tokio::test]
async fn server_errors_are_retried_later_and_client_errors_are_not() {
    let (url, hits) = sink(503).await;
    let (service, _) = with_webhook(&url).await;
    publish(&service).await;
    let report = service.drain_webhooks(BUDGET, 10).await.unwrap();
    assert_eq!((report.retried, report.complete), (1, true));
    assert_eq!(
        service.get_webhook_queue_size().await.unwrap(),
        1,
        "re-queued"
    );
    let later = service.drain_webhooks(BUDGET, 10).await.unwrap();
    assert_eq!(later.retried, 0, "not due yet");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let (url, _) = sink(410).await;
    let (service, _) = with_webhook(&url).await;
    publish(&service).await;
    let report = service.drain_webhooks(BUDGET, 10).await.unwrap();
    assert_eq!(report.client_errors, 1);
    assert_eq!(service.get_webhook_queue_size().await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_drains_deliver_each_row_once() {
    let (url, hits) = sink(200).await;
    let (service, _) = with_webhook(&url).await;
    for _ in 0..5 {
        publish(&service).await;
    }
    let drains: Vec<_> = (0..4)
        .map(|_| {
            let service = Arc::clone(&service);
            tokio::spawn(async move { service.drain_webhooks(BUDGET, 100).await })
        })
        .collect();
    let mut delivered = 0;
    for drain in drains {
        delivered += drain.await.unwrap().unwrap().delivered;
    }
    assert_eq!(delivered, 5);
    assert_eq!(hits.load(Ordering::SeqCst), 5);
}

#[tokio::test]
async fn revoked_services_get_nothing() {
    let (url, hits) = sink(200).await;
    let (service, service_id) = with_webhook(&url).await;
    publish(&service).await;
    service.revoke_service(service_id).await.unwrap();
    let report = service.drain_webhooks(BUDGET, 10).await.unwrap();
    assert_eq!(report.abandoned, 1);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    publish(&service).await;
    assert_eq!(
        service.get_webhook_queue_size().await.unwrap(),
        0,
        "not queued"
    );
}

#[test]
fn webhook_urls_must_be_https_unless_loopback_is_allowed() {
    assert!(validate_webhook_url("https://hooks.example.com/x", false).is_ok());
    assert!(validate_webhook_url("http://hooks.example.com/x", true).is_err());
    assert!(validate_webhook_url("http://127.0.0.1:9/x", false).is_err());
    assert!(validate_webhook_url("http://127.0.0.1:9/x", true).is_ok());
    assert!(validate_webhook_url("http://localhost/x", true).is_ok());
    assert!(validate_webhook_url("not a url", true).is_err());
}
