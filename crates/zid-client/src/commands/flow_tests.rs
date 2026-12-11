//! Recovery and enrollment flows of the CLI against an in-process server.
//!
//! Each machine is a separate session directory; the server runs on an
//! ephemeral port (multi-threaded: its startup uses `block_in_place`).

use std::path::Path;

use uuid::Uuid;
use zid_crypto::{
    derive_identity_signing_keypair, IdentitySigningKey, MachineEnrollmentRequest, ShamirShare,
};

use super::auth::login_with_passphrase;
use super::enrollment::{enroll_requested_machine, prepare_enrollment, NewMachine};
use super::identity::{register_identity, NewDevice};
use super::recovery::{recover_device, RecoveryInput};
use crate::storage::{load_and_reconstruct_neural_key, neural_key_from_user_shards};

const PASSPHRASE_A: &str = "first machine passphrase";
const PASSPHRASE_B: &str = "second machine passphrase";

/// `ShamirShare` is not `Clone`; a user would type the same shard again.
fn copy(shard: &ShamirShare) -> ShamirShare {
    ShamirShare::from_bytes(&shard.to_bytes()).unwrap()
}

struct TestServer {
    url: String,
}

/// A server on memory storage: the flows do not depend on the backend, and
/// the default build has no RocksDB.
async fn start_server() -> TestServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let storage = zid_server::config::StorageConfig::Memory;
    let config = zid_server::embedded_config(address, [7u8; 32], storage);
    tokio::spawn(zid_server::serve(listener, config));
    TestServer {
        url: format!("http://{address}"),
    }
}

async fn create_identity(server: &str, dir: &Path) -> (Uuid, Vec<ShamirShare>) {
    let device = NewDevice {
        device_name: "first",
        platform: "test",
    };
    let (response, shards) = register_identity(server, dir, &device, PASSPHRASE_A)
        .await
        .unwrap();
    (response.identity_id, shards)
}

async fn identity_of(server: &str, access_token: &str) -> Uuid {
    let body: serde_json::Value = reqwest::Client::new()
        .get(format!("{server}/v1/identity"))
        .bearer_auth(access_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    body["identity_id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_on_a_new_device_keeps_the_identity_without_a_session() {
    let server = start_server().await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (identity_id, shards) = create_identity(&server.url, dir_a.path()).await;
    login_with_passphrase(&server.url, dir_a.path(), PASSPHRASE_A)
        .await
        .unwrap();

    let input = RecoveryInput {
        identity_id,
        shards: &shards,
        device_name: "replacement",
        platform: "test",
    };
    let recovered = recover_device(&server.url, dir_b.path(), &input, PASSPHRASE_B)
        .await
        .unwrap();
    assert_eq!(recovered.user_shards.len(), 3);

    let login = login_with_passphrase(&server.url, dir_b.path(), PASSPHRASE_B)
        .await
        .unwrap();
    assert_eq!(login.machine_id, recovered.machine_id);
    assert_eq!(
        identity_of(&server.url, &login.access_token).await,
        identity_id
    );
    assert!(
        login_with_passphrase(&server.url, dir_a.path(), PASSPHRASE_A)
            .await
            .is_err(),
        "the lost machine is revoked"
    );

    // The recovered device's own split rebuilds the same identity key.
    let (neural_key, _) = load_and_reconstruct_neural_key(
        dir_b.path(),
        PASSPHRASE_B,
        copy(&recovered.user_shards[0]),
    )
    .unwrap();
    assert_eq!(
        neural_key_from_user_shards(&shards).unwrap().as_bytes(),
        neural_key.as_bytes()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_with_another_identitys_id_fails_and_stores_nothing() {
    let server = start_server().await;
    let (dir_a, dir_x, dir_b) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (_, shards) = create_identity(&server.url, dir_a.path()).await;
    let (other_identity, _) = create_identity(&server.url, dir_x.path()).await;

    let input = RecoveryInput {
        identity_id: other_identity,
        shards: &shards,
        device_name: "attacker",
        platform: "test",
    };
    let result = recover_device(&server.url, dir_b.path(), &input, PASSPHRASE_B).await;
    assert!(result.is_err());
    assert!(!crate::storage::credentials_path(dir_b.path()).exists());
}

/// Identity key from machine A's stored shards plus one user shard.
fn identity_key_on_a(dir_a: &Path, identity_id: Uuid, shard: &ShamirShare) -> IdentitySigningKey {
    let (neural_key, _) =
        load_and_reconstruct_neural_key(dir_a, PASSPHRASE_A, copy(shard)).unwrap();
    derive_identity_signing_keypair(&neural_key, &identity_id)
        .unwrap()
        .1
}

/// The new machine prepares a request; the approver signs and enrolls it.
async fn enroll(
    server: &str,
    approver_token: &str,
    identity_key: &IdentitySigningKey,
    new_dir: &Path,
    identity_id: Uuid,
) -> MachineEnrollmentRequest {
    let machine = NewMachine {
        identity_id,
        device_name: "laptop",
        platform: "test",
    };
    let token = prepare_enrollment(new_dir, &machine, PASSPHRASE_B)
        .unwrap()
        .to_token()
        .unwrap();
    assert!(prepare_enrollment(new_dir, &machine, PASSPHRASE_B).is_err());
    assert!(login_with_passphrase(server, new_dir, PASSPHRASE_B)
        .await
        .is_err());

    let request = MachineEnrollmentRequest::from_token(&token).unwrap();
    enroll_requested_machine(server, approver_token, &request, identity_key)
        .await
        .unwrap();
    request
}

#[tokio::test(flavor = "multi_thread")]
async fn enrolled_machine_logs_in_with_its_passphrase_only() {
    let server = start_server().await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (identity_id, shards) = create_identity(&server.url, dir_a.path()).await;
    let session_a = login_with_passphrase(&server.url, dir_a.path(), PASSPHRASE_A)
        .await
        .unwrap();

    let identity_key = identity_key_on_a(dir_a.path(), identity_id, &shards[1]);
    let request = enroll(
        &server.url,
        &session_a.access_token,
        &identity_key,
        dir_b.path(),
        identity_id,
    )
    .await;

    assert!(
        login_with_passphrase(&server.url, dir_b.path(), "wrong passphrase")
            .await
            .is_err()
    );
    let session_b = login_with_passphrase(&server.url, dir_b.path(), PASSPHRASE_B)
        .await
        .unwrap();
    assert_eq!(session_b.machine_id, request.machine_id);
    assert_eq!(
        identity_of(&server.url, &session_b.access_token).await,
        identity_id
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn machine_without_shards_approves_with_three_user_shards() {
    let server = start_server().await;
    let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
    let (identity_id, shards) = create_identity(&server.url, dirs[0].path()).await;
    let session_a = login_with_passphrase(&server.url, dirs[0].path(), PASSPHRASE_A)
        .await
        .unwrap();
    let key_a = identity_key_on_a(dirs[0].path(), identity_id, &shards[0]);
    enroll(
        &server.url,
        &session_a.access_token,
        &key_a,
        dirs[1].path(),
        identity_id,
    )
    .await;
    let session_b = login_with_passphrase(&server.url, dirs[1].path(), PASSPHRASE_B)
        .await
        .unwrap();

    // B stores no shards: one shard is not enough, three are.
    assert!(
        load_and_reconstruct_neural_key(dirs[1].path(), PASSPHRASE_B, copy(&shards[0])).is_err()
    );
    let neural_key = neural_key_from_user_shards(&shards).unwrap();
    let (_, key_b) = derive_identity_signing_keypair(&neural_key, &identity_id).unwrap();
    enroll(
        &server.url,
        &session_b.access_token,
        &key_b,
        dirs[2].path(),
        identity_id,
    )
    .await;
    assert!(
        login_with_passphrase(&server.url, dirs[2].path(), PASSPHRASE_B)
            .await
            .is_ok()
    );
}
