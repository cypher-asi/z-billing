//! Wallet sign-in, sign-up and linking over signed EIP-4361 nonces, with
//! real secp256k1 keys and in-memory storage.

use super::AuthMethodsService;
use crate::errors::AuthMethodsError;
use crate::siwe::SiweMessage;
use crate::types::WalletType;
use crate::wallet::{build_eip191_message, keccak256};
use crate::wallet_auth::{
    ExpectedProof, WalletAuthConfig, WalletNonceChallenge, WalletNoncePurpose, WalletNonceRequest,
    WalletProof,
};
use k256::ecdsa::SigningKey;
use std::sync::Arc;
use uuid::Uuid;
use zid_crypto::current_timestamp;
use zid_identity_core::IdentityCoreService;
use zid_policy::PolicyEngineImpl;
use zid_storage::EncryptedStorage;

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
type Service = AuthMethodsService<
    IdentityCoreService<Policy, NoEvents, EncryptedStorage>,
    Policy,
    EncryptedStorage,
>;

fn service() -> Service {
    let storage = Arc::new(EncryptedStorage::open_test().unwrap());
    let policy = Arc::new(PolicyEngineImpl::new(storage.clone()));
    let identity = Arc::new(
        IdentityCoreService::new(policy.clone(), Arc::new(NoEvents), storage.clone())
            .with_managed_keys(zid_identity_core::ManagedKeyring::new(1, [0x4d; 32])),
    );
    let setup = Arc::new(zid_crypto::generate_server_setup());
    AuthMethodsService::new(identity, policy, storage, setup)
        .with_wallet_auth_config(WalletAuthConfig::default())
}

/// An EVM wallet with a fixed key.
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

    /// personal_sign: 65 bytes r || s || v with v in {27, 28}.
    fn sign(&self, message: &str) -> Vec<u8> {
        let hash = keccak256(build_eip191_message(message).as_bytes());
        let (signature, recovery_id) = self.key.sign_prehash_recoverable(&hash).unwrap();
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(27 + recovery_id.to_byte());
        bytes
    }

    fn prove(&self, message: &str) -> WalletProof {
        WalletProof {
            message: message.to_string(),
            signature: self.sign(message),
        }
    }
}

fn request(wallet: &TestWallet, purpose: WalletNoncePurpose) -> WalletNonceRequest {
    WalletNonceRequest {
        purpose,
        wallet_type: WalletType::Ethereum,
        address: wallet.address.clone(),
        chain_id: None,
        identity_id: None,
    }
}

async fn nonce(service: &Service, request: WalletNonceRequest) -> WalletNonceChallenge {
    service.issue_wallet_nonce(request).await.unwrap()
}

/// Create an identity owned by `wallet`; returns its id.
async fn sign_up(service: &Service, wallet: &TestWallet) -> Uuid {
    let challenge = nonce(service, request(wallet, WalletNoncePurpose::SignUp)).await;
    let (created, verified) = service
        .sign_up_with_wallet(wallet.prove(&challenge.message), None)
        .await
        .unwrap();
    assert_eq!(verified.address, wallet.address);
    created.identity_id
}

async fn sign_in(service: &Service, proof: WalletProof) -> crate::Result<Uuid> {
    let result = service
        .sign_in_with_wallet(proof, "127.0.0.1".into(), "test".into())
        .await?;
    Ok(result.identity_id)
}

fn tampered(message: &str, mutate: impl Fn(&mut SiweMessage)) -> String {
    let mut fields = SiweMessage::parse(message).unwrap();
    mutate(&mut fields);
    fields.to_message_string()
}

#[tokio::test]
async fn sign_up_then_sign_in_succeeds() {
    let service = service();
    let wallet = TestWallet::new(1);
    let identity_id = sign_up(&service, &wallet).await;

    let challenge = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;
    assert!(challenge
        .message
        .starts_with("zauth.zero.tech wants you to sign in with your Ethereum account:\n"));
    assert!(challenge
        .message
        .contains(&format!("Nonce: {}", challenge.nonce)));
    let signed_in = sign_in(&service, wallet.prove(&challenge.message)).await;
    assert_eq!(signed_in.unwrap(), identity_id);
}

#[tokio::test]
async fn replayed_signature_is_rejected() {
    let service = service();
    let wallet = TestWallet::new(2);
    sign_up(&service, &wallet).await;
    let challenge = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;
    let proof = wallet.prove(&challenge.message);

    sign_in(&service, proof.clone()).await.unwrap();
    let replay = sign_in(&service, proof).await;
    assert!(matches!(replay, Err(AuthMethodsError::WalletNonceInvalid)));
}

/// M1 regression: a disabled identity's wallet no longer signs it in.
#[tokio::test]
async fn disabled_identity_cannot_sign_in() {
    use zid_identity_core::IdentityCore;
    let service = service();
    let wallet = TestWallet::new(12);
    let identity_id = sign_up(&service, &wallet).await;
    service
        .identity_core
        .disable_identity(identity_id)
        .await
        .unwrap();

    let challenge = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;
    let result = sign_in(&service, wallet.prove(&challenge.message)).await;
    assert!(
        matches!(result, Err(AuthMethodsError::IdentityNotActive { identity_id: id, .. }) if id == identity_id),
        "{result:?}"
    );
}

#[tokio::test]
async fn wrong_domain_is_rejected_without_burning_the_nonce() {
    let service = service();
    let wallet = TestWallet::new(3);
    sign_up(&service, &wallet).await;
    let challenge = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;

    let phished = tampered(&challenge.message, |m| {
        m.domain = "zauth-zero.tech".into();
        m.uri = "https://zauth-zero.tech".into();
    });
    let result = sign_in(&service, wallet.prove(&phished)).await;
    assert!(matches!(
        result,
        Err(AuthMethodsError::WalletMessageInvalid(_))
    ));

    sign_in(&service, wallet.prove(&challenge.message))
        .await
        .unwrap();
}

#[tokio::test]
async fn wrong_chain_is_rejected() {
    let service = service();
    let wallet = TestWallet::new(4);
    sign_up(&service, &wallet).await;
    let challenge = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;
    let other_chain = tampered(&challenge.message, |m| m.chain_id = "137".into());
    let result = sign_in(&service, wallet.prove(&other_chain)).await;
    assert!(matches!(
        result,
        Err(AuthMethodsError::WalletMessageInvalid(_))
    ));
}

#[tokio::test]
async fn expired_nonce_is_rejected() {
    let service = service();
    let wallet = TestWallet::new(5);
    let challenge = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;
    let expected = ExpectedProof {
        purpose: WalletNoncePurpose::SignIn,
        identity_id: None,
    };
    let later = current_timestamp() + WalletAuthConfig::default().nonce_ttl_secs + 1;
    let result = service
        .verify_wallet_proof_at(&wallet.prove(&challenge.message), expected, later)
        .await;
    assert!(matches!(result, Err(AuthMethodsError::WalletNonceExpired)));
}

#[tokio::test]
async fn wrong_signer_is_rejected() {
    let service = service();
    let victim = TestWallet::new(6);
    let attacker = TestWallet::new(7);
    sign_up(&service, &victim).await;
    let challenge = nonce(&service, request(&victim, WalletNoncePurpose::SignIn)).await;

    let forged = WalletProof {
        message: challenge.message.clone(),
        signature: attacker.sign(&challenge.message),
    };
    let result = sign_in(&service, forged).await;
    assert!(matches!(
        result,
        Err(AuthMethodsError::WalletAddressMismatch { .. })
    ));
}

#[tokio::test]
async fn unknown_nonce_is_rejected() {
    let service = service();
    let wallet = TestWallet::new(8);
    let challenge = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;
    let invented = tampered(&challenge.message, |m| m.nonce = "0123456789abcdef".into());
    let result = sign_in(&service, wallet.prove(&invented)).await;
    assert!(matches!(result, Err(AuthMethodsError::WalletNonceInvalid)));
}

#[tokio::test]
async fn link_requires_proof_from_the_wallet() {
    let service = service();
    let attacker = TestWallet::new(9);
    let victim = TestWallet::new(10);
    let attacker_identity = sign_up(&service, &attacker).await;

    let link_request = WalletNonceRequest {
        identity_id: Some(attacker_identity),
        ..request(&victim, WalletNoncePurpose::Link)
    };
    let challenge = nonce(&service, link_request).await;
    let without_proof = WalletProof {
        message: challenge.message.clone(),
        signature: attacker.sign(&challenge.message),
    };
    let result = service.link_wallet(attacker_identity, without_proof).await;
    assert!(matches!(
        result,
        Err(AuthMethodsError::WalletAddressMismatch { .. })
    ));

    // The victim wallet was never linked, so it can still sign up.
    sign_up(&service, &victim).await;
}

#[tokio::test]
async fn link_nonce_is_bound_to_purpose_and_identity() {
    let service = service();
    let owner = TestWallet::new(11);
    let other = TestWallet::new(12);
    let wallet = TestWallet::new(13);
    let owner_identity = sign_up(&service, &owner).await;
    let other_identity = sign_up(&service, &other).await;

    let sign_in_nonce = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;
    let result = service
        .link_wallet(owner_identity, wallet.prove(&sign_in_nonce.message))
        .await;
    assert!(matches!(
        result,
        Err(AuthMethodsError::WalletMessageInvalid(_))
    ));

    let link_request = WalletNonceRequest {
        identity_id: Some(owner_identity),
        ..request(&wallet, WalletNoncePurpose::Link)
    };
    let challenge = nonce(&service, link_request).await;
    let proof = wallet.prove(&challenge.message);
    let result = service.link_wallet(other_identity, proof.clone()).await;
    assert!(matches!(
        result,
        Err(AuthMethodsError::WalletMessageInvalid(_))
    ));

    service.link_wallet(owner_identity, proof).await.unwrap();
    let challenge = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;
    let signed_in = sign_in(&service, wallet.prove(&challenge.message)).await;
    assert_eq!(signed_in.unwrap(), owner_identity);
}

/// Nonces are issued alike for linked and unlinked wallets, so the
/// unauthenticated nonce endpoint does not reveal which wallets have
/// accounts; the signed proof is refused instead.
#[tokio::test]
async fn linked_wallet_gets_nonces_but_cannot_sign_up_or_link_again() {
    let service = service();
    let wallet = TestWallet::new(14);
    let identity_id = sign_up(&service, &wallet).await;
    let unlinked = TestWallet::new(17);
    let (linked_nonce, unlinked_nonce) = (
        service
            .issue_wallet_nonce(request(&wallet, WalletNoncePurpose::SignUp))
            .await,
        service
            .issue_wallet_nonce(request(&unlinked, WalletNoncePurpose::SignUp))
            .await,
    );
    let challenge = linked_nonce.unwrap();
    assert!(unlinked_nonce.is_ok());
    let sign_up_again = service
        .sign_up_with_wallet(wallet.prove(&challenge.message), None)
        .await;
    assert!(sign_up_again.is_err());

    let link_request = WalletNonceRequest {
        identity_id: Some(identity_id),
        ..request(&wallet, WalletNoncePurpose::Link)
    };
    let challenge = nonce(&service, link_request).await;
    let link_again = service
        .link_wallet(identity_id, wallet.prove(&challenge.message))
        .await;
    assert!(link_again.is_err());
}

#[tokio::test]
async fn cleanup_removes_expired_nonces_only() {
    let service = service();
    let wallet = TestWallet::new(15);
    let long_ago = current_timestamp() - 3600;
    service
        .issue_wallet_nonce_at(request(&wallet, WalletNoncePurpose::SignIn), long_ago)
        .await
        .unwrap();
    let fresh = nonce(&service, request(&wallet, WalletNoncePurpose::SignIn)).await;

    let stats = service.cleanup_expired_data().await.unwrap();
    assert_eq!(stats.wallet_nonces_removed, 1);
    // The fresh nonce survived cleanup: it still reaches the signature check.
    let wrong_key = TestWallet::new(16);
    let proof = WalletProof {
        message: fresh.message.clone(),
        signature: wrong_key.sign(&fresh.message),
    };
    let result = sign_in(&service, proof).await;
    assert!(matches!(
        result,
        Err(AuthMethodsError::WalletAddressMismatch { .. })
    ));
}
