//! Recovery and enrollment flows of the desktop app against an in-process
//! server (multi-threaded: the server's startup uses `block_in_place`).

use uuid::Uuid;
use zid_crypto::MachineEnrollmentRequest;

use crate::infra::http_client::HttpClient;
use crate::service::{join, key_shard, machine, onboarding};

const PASSPHRASE_A: &str = "first device passphrase";
const PASSPHRASE_B: &str = "second device passphrase";

struct TestServer {
    url: String,
    _data: tempfile::TempDir,
}

async fn start_server() -> TestServer {
    let data = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let path = data.path().to_path_buf();
    tokio::spawn(async move { zid_server::serve_embedded(listener, path).await });
    TestServer { url, _data: data }
}

fn client(server: &TestServer) -> HttpClient {
    HttpClient::new(&server.url).unwrap()
}

fn signed_in(server: &TestServer, access_token: &str) -> HttpClient {
    let mut client = client(server);
    client.set_access_token(Some(access_token.to_string()));
    client
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_keeps_the_identity_and_revokes_the_lost_device() {
    let server = start_server().await;
    let created = onboarding::create_identity(&client(&server), PASSPHRASE_A)
        .await
        .unwrap();
    let identity_id = created.identity.identity_id;

    // A fresh client with no session, as on a new device.
    let recovered = onboarding::recover_identity(
        &client(&server),
        identity_id,
        &created.user_shard_hexes,
        PASSPHRASE_B,
    )
    .await
    .unwrap();
    assert_eq!(recovered.identity.identity_id, identity_id);
    assert_eq!(recovered.user_shard_hexes.len(), 3);
    assert!(recovered.stored_credentials.shards.is_some());

    let (_, identity) = onboarding::login(
        &client(&server),
        PASSPHRASE_B,
        &recovered.stored_credentials,
    )
    .await
    .unwrap();
    assert_eq!(identity.identity_id, identity_id);
    assert!(
        onboarding::login(&client(&server), PASSPHRASE_A, &created.stored_credentials)
            .await
            .is_err(),
        "the lost device is revoked"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_with_another_identitys_id_fails() {
    let server = start_server().await;
    let mine = onboarding::create_identity(&client(&server), PASSPHRASE_A)
        .await
        .unwrap();
    let other = onboarding::create_identity(&client(&server), PASSPHRASE_A)
        .await
        .unwrap();

    let result = onboarding::recover_identity(
        &client(&server),
        other.identity.identity_id,
        &mine.user_shard_hexes,
        PASSPHRASE_B,
    )
    .await;
    assert!(result.is_err());
    assert!(
        onboarding::login(&client(&server), PASSPHRASE_A, &other.stored_credentials)
            .await
            .is_ok(),
        "a failed recovery revokes nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn enrolled_device_logs_in_with_its_passphrase_only() {
    let server = start_server().await;
    let device_a = onboarding::create_identity(&client(&server), PASSPHRASE_A)
        .await
        .unwrap();
    let identity_id = device_a.identity.identity_id;

    // Device B: its own root, no shards; unknown to the server until approved.
    let (creds_b, request) =
        join::prepare_device(identity_id, "Laptop", "linux", PASSPHRASE_B).unwrap();
    assert!(creds_b.shards.is_none());
    let token = request.to_token().unwrap();
    assert!(onboarding::login(&client(&server), PASSPHRASE_B, &creds_b)
        .await
        .is_err());

    // Device A: passphrase + one user shard rebuild the identity key.
    let request = MachineEnrollmentRequest::from_token(&token).unwrap();
    let identity_key = key_shard::identity_key_from_device(
        &device_a.stored_credentials,
        PASSPHRASE_A,
        &device_a.user_shard_hexes[0],
    )
    .unwrap();
    let client_a = signed_in(&server, &device_a.session.access_token);
    let enrolled = machine::enroll(&client_a, &request, &identity_key)
        .await
        .unwrap();
    assert_eq!(enrolled.machine_id, creds_b.machine_id);

    // Device B: passphrase only.
    assert!(
        onboarding::login(&client(&server), "wrong passphrase", &creds_b)
            .await
            .is_err()
    );
    let (session_b, identity) = onboarding::login(&client(&server), PASSPHRASE_B, &creds_b)
        .await
        .unwrap();
    assert_eq!(identity.identity_id, identity_id);

    // Device B holds no shards: it approves a third device with 3 user shards.
    let (creds_c, request_c) =
        join::prepare_device(identity_id, "Phone", "linux", PASSPHRASE_B).unwrap();
    let identity_key =
        key_shard::identity_key_from_shards(&identity_id, &device_a.user_shard_hexes).unwrap();
    let client_b = signed_in(&server, &session_b.access_token);
    machine::enroll(&client_b, &request_c, &identity_key)
        .await
        .unwrap();
    assert!(onboarding::login(&client(&server), PASSPHRASE_B, &creds_c)
        .await
        .is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn enrollment_for_another_identity_is_rejected() {
    let server = start_server().await;
    let device_a = onboarding::create_identity(&client(&server), PASSPHRASE_A)
        .await
        .unwrap();
    // A request naming an identity this device's key does not belong to.
    let (_, request) =
        join::prepare_device(Uuid::new_v4(), "Laptop", "linux", PASSPHRASE_B).unwrap();
    let identity_key = key_shard::identity_key_from_device(
        &device_a.stored_credentials,
        PASSPHRASE_A,
        &device_a.user_shard_hexes[1],
    )
    .unwrap();
    let client_a = signed_in(&server, &device_a.session.access_token);
    assert!(machine::enroll(&client_a, &request, &identity_key)
        .await
        .is_err());
}
