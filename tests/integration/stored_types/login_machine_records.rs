//! Login virtual machine records: which machine email, OAuth and wallet
//! sessions of an identity are bound to.

use uuid::Uuid;
use zid_storage::CF_LOGIN_VIRTUAL_MACHINES;

use super::harness::{Db, Write};

/// Written with `batch.insert` alongside the machine it names.
#[tokio::test]
async fn login_virtual_machine_records() {
    let db = Db::new().await;
    let (identity_id, machine_id) = (Uuid::new_v4(), Uuid::new_v4());
    db.round_trip(
        CF_LOGIN_VIRTUAL_MACHINES,
        &identity_id,
        &machine_id,
        Write::Batch,
        machine_id.as_bytes(),
    )
    .await;
}
