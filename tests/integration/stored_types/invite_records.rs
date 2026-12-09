//! Pending namespace invites.

use uuid::Uuid;
use zid_identity_core::{NamespaceInvite, NamespaceRole};
use zid_storage::CF_NAMESPACE_INVITES;

use super::harness::{Db, Write};

/// Pending namespace invites, keyed `(identity_id, namespace_id)` and
/// listed by identity prefix.
#[tokio::test]
async fn namespace_invite_records() {
    let db = Db::new().await;
    let invite = |identity_id, namespace_id| NamespaceInvite {
        namespace_id,
        identity_id,
        role: NamespaceRole::Member,
        invited_by: Uuid::new_v4(),
        created_at: 1_700_000_000,
        expires_at: 1_700_604_800,
    };
    let cf = CF_NAMESPACE_INVITES;
    let key = (Uuid::new_v4(), Uuid::new_v4());
    let other = (Uuid::new_v4(), Uuid::new_v4());
    for k in [key, other] {
        db.round_trip(cf, &k, &invite(k.0, k.1), Write::Put, b"")
            .await;
    }
    db.assert_prefix::<_, _, NamespaceInvite>(cf, &key.0, &key, &other)
        .await;
}
