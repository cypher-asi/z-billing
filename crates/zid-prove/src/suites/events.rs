//! Revocation events reach integrations: a revoked session shows up in the
//! polling feed, and the webhook drain posts it to a local sink.
//!
//! Runs inside the admin suite, which owns the integration and its key. The
//! webhook half needs `ZID_PROVE_WEBHOOK_SINK=1` (the server can reach this
//! machine's loopback and accepts `http://` loopback webhooks) and the cron
//! secret; otherwise it is skipped.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::api::short;
use crate::ctx::{machine_session, Ctx};
use crate::keys::Machine;

/// A webhook receiver on 127.0.0.1 that keeps every request it gets.
pub struct WebhookSink {
    pub url: String,
    received: Arc<Mutex<Vec<String>>>,
}

impl WebhookSink {
    /// Start one when the operator allows it (`ZID_PROVE_WEBHOOK_SINK=1`).
    pub async fn start_if_enabled() -> Option<Self> {
        if std::env::var("ZID_PROVE_WEBHOOK_SINK").ok().as_deref() != Some("1") {
            return None;
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.ok()?;
        let url = format!("http://{}/zauth-proof-hook", listener.local_addr().ok()?);
        let received = Arc::new(Mutex::new(Vec::new()));
        let store = Arc::clone(&received);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let store = Arc::clone(&store);
                tokio::spawn(async move {
                    let request = read_request(&mut socket).await;
                    store.lock().await.push(request);
                    let reply = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        Some(Self { url, received })
    }

    async fn requests(&self) -> Vec<String> {
        self.received.lock().await.clone()
    }
}

/// Read headers and a `Content-Length` body (small; bounded by 64 KiB).
async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    while data.len() < 64 * 1024 {
        let Ok(n) = socket.read(&mut chunk).await else {
            break;
        };
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&data);
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            if data.len() >= end + 4 + length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

/// Revoke a fresh session of the admin and expect its event in the feed;
/// returns the event id.
pub async fn session_event_in_feed(
    ctx: &Ctx,
    admin_machine: &Machine,
    namespace: Uuid,
    api_key: &str,
) -> Result<(String, String)> {
    let session = machine_session(&ctx.api, admin_machine).await?;
    let body = json!({ "session_id": session.session_id });
    let reply = ctx
        .api
        .post("/v1/session/revoke", session.token(), &body)
        .await?;
    if reply.status != 204 {
        bail!("revoke HTTP {}: {}", reply.status, short(&reply.body));
    }
    let path = format!("/v1/integrations/events?namespace={namespace}&after=0");
    let page = ctx.api.get(&path, Some(api_key)).await?.expect(200)?;
    let event = page["events"]
        .as_array()
        .and_then(|events| {
            events
                .iter()
                .find(|event| event["session_id"] == Value::String(session.session_id.clone()))
        })
        .with_context(|| {
            format!(
                "no event for session {}: {}",
                session.session_id,
                short(&page)
            )
        })?;
    let event_id = event["event_id"].as_str().unwrap_or_default().to_string();
    let detail = format!(
        "event {event_id} ({}), sequence {}",
        event["event_type"], event["sequence"]
    );
    Ok((event_id, detail))
}

/// Run the webhook drain and expect the sink to have received `event_id`.
pub async fn webhook_delivered(
    ctx: &Ctx,
    sink: &WebhookSink,
    secret: &str,
    event_id: &str,
) -> Result<String> {
    let report = ctx
        .api
        .get("/cron/webhooks", Some(secret))
        .await?
        .expect(200)?;
    for _ in 0..20 {
        let requests = sink.requests().await;
        let hit = requests.iter().find(|request| {
            request
                .to_ascii_lowercase()
                .contains(&format!("x-zeroauth-event-id: {event_id}"))
        });
        if let Some(request) = hit {
            if !request
                .to_ascii_lowercase()
                .contains("x-zeroauth-signature: sha256=")
            {
                bail!("delivery is not signed");
            }
            return Ok(format!("signed POST received; drain {}", short(&report)));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!(
        "sink got {} request(s), none for event {event_id}; drain {}",
        sink.requests().await.len(),
        short(&report)
    )
}
