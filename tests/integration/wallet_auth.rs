//! Wallet nonces shared by several server instances on one Postgres
//! database, as on Vercel: a nonce issued by one instance is accepted by
//! another, and when instances race on the same signed message exactly one
//! wins (the claim is an atomic `put_if_absent`, not `exists` + `put`).

use k256::ecdsa::SigningKey;
use std::sync::Arc;
use uuid::Uuid;
use zid_identity_core::IdentityCoreService;
use zid_methods::wallet::{build_eip191_message, keccak256};
use zid_methods::{
    AuthMethodsError, AuthMethodsService, WalletNoncePurpose, WalletNonceRequest, WalletProof,
    WalletType,
};
use zid_policy::PolicyEngineImpl;
use zid_storage::testing::{fresh_database_url, test_cipher, test_config};
use zid_storage::EncryptedStorage;

const RACE_ROUNDS: usize = 8;

struct NoEvents;

#[async_trait::async_trait]
impl zid_identity_core::EventPublisher for NoEvents {
    async fn publish(
        &self,
        _event: zid_identity_core::RevocationEvent,
    ) -> zid_identity_core::Result<()> {
        Ok(())
    }
}

type Policy = PolicyEngineImpl<EncryptedStorage>;
type Instance = AuthMethodsService<
    IdentityCoreService<Policy, NoEvents, EncryptedStorage>,
    Policy,
    EncryptedStorage,
>;

/// One server instance: its own connection pool and services.
async fn instance(url: &str) -> Instance {
    let storage = EncryptedStorage::postgres(&test_config(url), test_cipher())
        .await
        .expect("postgres storage");
    let storage = Arc::new(storage);
    let policy = Arc::new(PolicyEngineImpl::new(storage.clone()));
    let identity = Arc::new(
        IdentityCoreService::new(policy.clone(), Arc::new(NoEvents), storage.clone())
            .with_managed_keys(zid_identity_core::ManagedKeyring::new(1, [0x4d; 32])),
    );
    let setup = Arc::new(zid_crypto::generate_server_setup());
    AuthMethodsService::new(identity, policy, storage, setup)
}

/// Two instances on one fresh database.
async fn two_instances() -> (Instance, Instance) {
    let url = fresh_database_url().await.expect("fresh test database");
    (instance(&url).await, instance(&url).await)
}

struct TestWallet {
    key: SigningKey,
    address: String,
}

impl TestWallet {
    fn new(seed: u8) -> Self {
        let key = SigningKey::from_slice(&[seed; 32]).unwrap();
        let point = key.verifying_key().to_encoded_point(false);
        let hash = keccak256(&point.as_bytes()[1..]);
        let address = format!("0x{}", hex::encode(&hash[12..]));
        Self { key, address }
    }

    fn prove(&self, message: &str) -> WalletProof {
        let hash = keccak256(build_eip191_message(message).as_bytes());
        let (signature, recovery_id) = self.key.sign_prehash_recoverable(&hash).unwrap();
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(27 + recovery_id.to_byte());
        WalletProof {
            message: message.to_string(),
            signature: bytes,
        }
    }

    fn request(&self, purpose: WalletNoncePurpose) -> WalletNonceRequest {
        WalletNonceRequest {
            purpose,
            wallet_type: WalletType::Ethereum,
            address: self.address.clone(),
            chain_id: None,
            identity_id: None,
        }
    }
}

async fn sign_in(instance: &Instance, proof: WalletProof) -> zid_methods::Result<Uuid> {
    let result = instance
        .sign_in_with_wallet(proof, "127.0.0.1".into(), "test".into())
        .await?;
    Ok(result.identity_id)
}

/// Exactly one result is `Ok`; the other is a rejected (reused) nonce.
fn assert_one_winner<T: std::fmt::Debug>(
    a: zid_methods::Result<T>,
    b: zid_methods::Result<T>,
) -> T {
    match (a, b) {
        (Ok(won), Err(AuthMethodsError::WalletNonceInvalid))
        | (Err(AuthMethodsError::WalletNonceInvalid), Ok(won)) => won,
        other => panic!("expected exactly one winner, got {other:?}"),
    }
}

#[tokio::test]
async fn nonce_issued_by_one_instance_is_accepted_once_by_another() {
    let (a, b) = two_instances().await;
    let wallet = TestWallet::new(21);

    let sign_up = a
        .issue_wallet_nonce(wallet.request(WalletNoncePurpose::SignUp))
        .await
        .unwrap();
    let (created, _) = b
        .sign_up_with_wallet(wallet.prove(&sign_up.message), None)
        .await
        .unwrap();

    let challenge = b
        .issue_wallet_nonce(wallet.request(WalletNoncePurpose::SignIn))
        .await
        .unwrap();
    let proof = wallet.prove(&challenge.message);
    assert_eq!(
        sign_in(&a, proof.clone()).await.unwrap(),
        created.identity_id
    );
    assert!(matches!(
        sign_in(&b, proof.clone()).await,
        Err(AuthMethodsError::WalletNonceInvalid)
    ));
    assert!(matches!(
        sign_in(&a, proof).await,
        Err(AuthMethodsError::WalletNonceInvalid)
    ));
}

#[tokio::test]
async fn racing_instances_accept_a_sign_in_only_once() {
    let (a, b) = two_instances().await;
    let wallet = TestWallet::new(22);
    let sign_up = a
        .issue_wallet_nonce(wallet.request(WalletNoncePurpose::SignUp))
        .await
        .unwrap();
    let (created, _) = a
        .sign_up_with_wallet(wallet.prove(&sign_up.message), None)
        .await
        .unwrap();

    for _ in 0..RACE_ROUNDS {
        let challenge = a
            .issue_wallet_nonce(wallet.request(WalletNoncePurpose::SignIn))
            .await
            .unwrap();
        let proof = wallet.prove(&challenge.message);
        let (first, second) = tokio::join!(sign_in(&a, proof.clone()), sign_in(&b, proof));
        assert_eq!(assert_one_winner(first, second), created.identity_id);
    }
}

#[tokio::test]
async fn racing_instances_create_one_identity_per_sign_up() {
    let (a, b) = two_instances().await;
    let wallet = TestWallet::new(23);
    let challenge = b
        .issue_wallet_nonce(wallet.request(WalletNoncePurpose::SignUp))
        .await
        .unwrap();
    let proof = wallet.prove(&challenge.message);
    let (first, second) = tokio::join!(
        a.sign_up_with_wallet(proof.clone(), None),
        b.sign_up_with_wallet(proof, None)
    );
    assert_one_winner(first, second);
}
