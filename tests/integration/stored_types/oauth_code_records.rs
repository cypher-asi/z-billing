//! OAuth authorization codes issued to registered clients (zpay).

use uuid::Uuid;
use zid_sessions::AuthorizationCodeRecord;
use zid_storage::CF_OAUTH_AUTHORIZATION_CODES;

use super::harness::{Db, Write};

/// Stored with `put` under the hex SHA-256 of the code, a `String` key; the
/// redirect URI must only appear sealed.
#[tokio::test]
async fn authorization_code_records() {
    let db = Db::new().await;
    let code = AuthorizationCodeRecord {
        client_id: "zpay-operator".to_string(),
        redirect_uri: "https://zpay.zero.tech/operator/api/sign-in/callback".to_string(),
        code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string(),
        audience: "z-billing".to_string(),
        session_id: Uuid::new_v4(),
        identity_id: Uuid::new_v4(),
        created_at: 1_700_000_000,
        expires_at: 1_700_000_060,
    };
    let key = "9f".repeat(32);
    let marker = code.redirect_uri.as_bytes();
    db.round_trip(
        CF_OAUTH_AUTHORIZATION_CODES,
        &key,
        &code,
        Write::Put,
        marker,
    )
    .await;
}
