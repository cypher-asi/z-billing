//! The webhook address policy, DNS pinning and redirects.

use super::*;
use crate::types::{DeliveryStatus, EventType, RevocationEvent, WebhookConfig};
use crate::webhook::deliver_webhook;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

#[test]
fn registration_refuses_non_public_targets() {
    let cases: &[(&str, bool, bool)] = &[
        // (url, allow_loopback, accepted)
        ("https://hooks.example.com/x", false, true),
        ("https://93.184.216.34/x", false, true),
        ("https://[2606:4700::1111]/x", false, true),
        ("http://hooks.example.com/x", false, false),
        ("http://hooks.example.com/x", true, false),
        ("ftp://hooks.example.com/x", false, false),
        ("not a url", true, false),
        ("https://127.0.0.1/x", false, false),
        ("https://2130706433/x", false, false),
        ("https://0x7f.1/x", false, false),
        ("https://localhost/x", false, false),
        ("https://app.localhost/x", false, false),
        ("https://10.1.2.3/x", false, false),
        ("https://172.16.0.1/x", false, false),
        ("https://192.168.1.1/x", false, false),
        ("https://100.100.100.200/x", false, false),
        ("https://169.254.169.254/latest/meta-data", false, false),
        ("https://168.63.129.16/x", false, false),
        ("https://0.0.0.0/x", false, false),
        ("https://[::1]/x", false, false),
        ("https://[::ffff:169.254.169.254]/x", false, false),
        ("https://[64:ff9b::a00:1]/x", false, false),
        ("https://[2002:a00:1::]/x", false, false),
        ("https://[fd00:ec2::254]/x", false, false),
        ("https://[fe80::1]/x", false, false),
        ("https://metadata.google.internal/x", false, false),
        ("https://metadata/x", false, false),
        ("https://printer.local/x", false, false),
        ("https://10.1.2.3/x", true, false),
        ("https://169.254.169.254/x", true, false),
        ("http://127.0.0.1:9/x", false, false),
        ("http://127.0.0.1:9/x", true, true),
        ("http://[::1]:9/x", true, true),
        ("http://localhost/x", true, true),
        ("https://localhost/x", true, true),
    ];
    for (url, allow_loopback, accepted) in cases {
        let result = check_webhook_url(url, *allow_loopback);
        assert_eq!(
            result.is_ok(),
            *accepted,
            "{url} (loopback {allow_loopback}): {result:?}"
        );
        if let Err(error) = result {
            assert!(matches!(error, Error::InvalidWebhookUrl(_)), "{error}");
        }
    }
}

#[test]
fn public_addresses_are_told_from_internal_ones() {
    let cases: &[(&str, bool)] = &[
        ("8.8.8.8", true),
        ("1.1.1.1", true),
        ("172.32.0.1", true),
        ("100.128.0.1", true),
        ("2606:4700::1111", true),
        ("::ffff:8.8.8.8", true),
        ("64:ff9b::808:808", true),
        ("172.31.255.255", false),
        ("100.64.0.1", false),
        ("198.18.0.1", false),
        ("192.0.2.1", false),
        ("224.0.0.1", false),
        ("255.255.255.255", false),
        ("::", false),
        ("::127.0.0.1", false),
        ("::ffff:10.0.0.1", false),
        ("2001:db8::1", false),
        ("fc00::1", false),
        ("fec0::1", false),
        ("ff02::1", false),
    ];
    for (ip, public) in cases {
        let parsed: IpAddr = ip.parse().unwrap();
        assert_eq!(is_public_ip(parsed), *public, "{ip}");
    }
}

fn named_target(url: &str, name: &str) -> WebhookTarget {
    WebhookTarget {
        url: Url::parse(url).unwrap(),
        host: Host::Name(name.to_string()),
    }
}

#[tokio::test]
async fn delivery_refuses_names_that_resolve_to_internal_addresses() {
    let target = named_target("https://localhost/x", "localhost");
    let refused = target.resolve(false).await.unwrap_err();
    assert!(matches!(refused, Error::InvalidWebhookUrl(_)), "{refused}");
    let allowed = target.resolve(true).await.unwrap();
    assert!(!allowed.is_empty());
    assert!(allowed.iter().all(|addr| is_loopback(addr.ip())));
}

fn event() -> RevocationEvent {
    RevocationEvent {
        event_id: Uuid::new_v4(),
        event_type: EventType::MachineRevoked,
        namespace_id: Uuid::new_v4(),
        identity_id: Uuid::new_v4(),
        machine_id: None,
        session_id: None,
        sequence: 1,
        timestamp: 1,
        reason: "target test".to_string(),
    }
}

#[tokio::test]
async fn delivery_refuses_internal_targets_without_connecting() {
    for url in [
        "https://127.0.0.1:1/x",
        "https://10.0.0.1/x",
        "http://127.0.0.1:1/x",
    ] {
        let config = WebhookConfig {
            url: url.to_string(),
            secret: [1; 32],
            enabled: true,
        };
        let error = deliver_webhook(&event(), &config, false, 0)
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidWebhookUrl(_)),
            "{url}: {error}"
        );
    }
}

/// A receiver answering every request with `status` and a `Location`
/// pointing back at itself; counts requests.
async fn sink(status: u16) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buffer = vec![0u8; 16 * 1024];
            let _ = socket.read(&mut buffer).await;
            counter.fetch_add(1, Ordering::SeqCst);
            let reply = format!(
                "HTTP/1.1 {status} X\r\nLocation: http://{addr}/again\r\n\
                 Content-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    (addr, hits)
}

#[tokio::test]
async fn the_client_connects_only_to_the_pinned_addresses() {
    let (addr, hits) = sink(200).await;
    let port = addr.port();
    let url = format!("http://webhook-sink.invalid:{port}/hook");
    let target = named_target(&url, "webhook-sink.invalid");
    let client = pinned_client(&target, vec![addr]).unwrap();

    let response = client.post(target.url().clone()).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let other = format!("http://other.invalid:{port}/hook");
    assert!(
        client.post(other).send().await.is_err(),
        "other names do not resolve"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn redirects_are_not_followed_and_count_as_client_errors() {
    let (addr, hits) = sink(307).await;
    let config = WebhookConfig {
        url: format!("http://{addr}/hook"),
        secret: [1; 32],
        enabled: true,
    };
    let status = deliver_webhook(&event(), &config, true, 0).await.unwrap();
    assert_eq!(status, DeliveryStatus::ClientError);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "the redirect was not followed"
    );
}
