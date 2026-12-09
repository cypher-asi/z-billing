//! Sessions are only bound to machines of the identity they are for.

use super::helpers::*;
use crate::*;
use zid_storage::column_families::CF_SESSIONS_BY_IDENTITY;
use zid_storage::Storage;

/// H2 regression: a session for one identity on another identity's machine
/// would carry that machine's capabilities, so it is refused and nothing is
/// stored.
#[tokio::test]
async fn session_on_another_identitys_machine_is_refused() {
    let (storage, _temp_dir) = create_test_storage();
    let identity_core = create_test_identity_service(storage.clone());
    let sessions = create_test_session_service(storage.clone(), identity_core.clone()).await;
    let (victim, _, victim_namespace) = create_test_identity_with_machine(&identity_core).await;
    let (_, attacker_machine, _) = create_test_identity_with_machine(&identity_core).await;

    let refused = sessions
        .create_session(victim, attacker_machine, victim_namespace, vec![], vec![])
        .await;

    assert!(matches!(
        refused,
        Err(SessionError::MachineNotOwned { machine_id, identity_id })
            if machine_id == attacker_machine && identity_id == victim
    ));
    let stored: Vec<(Vec<u8>, Vec<u8>)> = storage.scan_all(CF_SESSIONS_BY_IDENTITY).await.unwrap();
    assert!(stored.is_empty());
}
