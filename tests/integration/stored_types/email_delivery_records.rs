//! Email delivery status: the last send outcome `/ready` reports.

use zid_server::email::SendOutcome;
use zid_storage::CF_EMAIL_DELIVERY_STATUS;

use super::harness::{Db, Write};

/// Every send overwrites the one `last_send` row with `put`.
#[tokio::test]
async fn email_delivery_status_records() {
    let db = Db::new().await;
    let outcome = SendOutcome {
        outcome: "rejected".to_string(),
        status: Some(403),
        cause: Some("from_domain_not_verified".to_string()),
    };
    let marker = b"from_domain_not_verified";
    db.round_trip(
        CF_EMAIL_DELIVERY_STATUS,
        &"last_send",
        &outcome,
        Write::Put,
        marker,
    )
    .await;
}
