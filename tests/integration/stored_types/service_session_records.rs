//! Service session markers of registered service identities (aura-gateway).

use uuid::Uuid;
use zid_sessions::ServiceSessionRecord;
use zid_storage::CF_SERVICE_SESSIONS;

use super::harness::{Db, Write};

/// Stored with `put` under the session id's bytes, like `sessions`; the
/// audience must only appear sealed.
#[tokio::test]
async fn service_session_records() {
    let db = Db::new().await;
    let session_id = Uuid::new_v4();
    let record = ServiceSessionRecord {
        identity_id: Uuid::new_v4(),
        audience: "z-billing-marker".to_string(),
        created_at: 1_700_000_000,
        expires_at: 1_702_592_000,
    };
    let marker = record.audience.as_bytes();
    db.round_trip(
        CF_SERVICE_SESSIONS,
        session_id.as_bytes(),
        &record,
        Write::Put,
        marker,
    )
    .await;
}
