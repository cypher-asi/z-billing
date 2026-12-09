//! What live accounts stored under zid 0.6.0 still works under the pinned zid.
//!
//! `tests/vectors/zid-0.6.0.json` was written once by zid 0.6.0 (rev
//! 0306b58522edc741119690490d10105472d97cdc) through zauth's own functions.
//! Never regenerate it: its point is that the bytes come from the old
//! release. Signatures are hedged (randomized), so only stored ones show
//! that signatures already on live accounts still verify.

use serde::Deserialize;
use uuid::Uuid;
use zid_crypto::{
    derive_identity_signing_keypair, derive_machine_keypair, shamir_combine,
    verify_identity_signature, verify_machine_signature, MachineKeyCapabilities, NeuralKey,
    ShamirShare, SignaturePurpose,
};

const VECTORS: &str = include_str!("../vectors/zid-0.6.0.json");

#[derive(Deserialize)]
struct Vectors {
    zid_version: String,
    neural_key: String,
    identity_id: Uuid,
    machine_id: Uuid,
    epoch: u64,
    capabilities: u32,
    identity_verifying_key_blake3: String,
    machine_public_key_blake3: String,
    message: String,
    identity_signature: String,
    machine_signature: String,
    shares_hex: Vec<String>,
}

fn vectors() -> Vectors {
    let vectors: Vectors = serde_json::from_str(VECTORS).unwrap();
    assert_eq!(vectors.zid_version, "0.6.0");
    vectors
}

fn neural_key_bytes(vectors: &Vectors) -> [u8; 32] {
    hex::decode(&vectors.neural_key)
        .unwrap()
        .try_into()
        .unwrap()
}

fn neural_key(vectors: &Vectors) -> NeuralKey {
    NeuralKey::from_bytes(&neural_key_bytes(vectors))
}

fn identity_verifying_key(vectors: &Vectors) -> Vec<u8> {
    derive_identity_signing_keypair(&neural_key(vectors), &vectors.identity_id)
        .unwrap()
        .0
}

fn machine_public_key(vectors: &Vectors) -> Vec<u8> {
    let capabilities = MachineKeyCapabilities::from_bits(vectors.capabilities).unwrap();
    derive_machine_keypair(
        &neural_key(vectors),
        &vectors.identity_id,
        &vectors.machine_id,
        vectors.epoch,
        capabilities,
    )
    .unwrap()
    .public_key()
    .to_bytes()
}

#[test]
fn identity_key_derives_to_the_same_bytes() {
    let vectors = vectors();
    let key = identity_verifying_key(&vectors);
    assert_eq!(
        blake3::hash(&key).to_hex().as_str(),
        vectors.identity_verifying_key_blake3
    );
}

#[test]
fn machine_key_derives_to_the_same_bytes() {
    let vectors = vectors();
    let key = machine_public_key(&vectors);
    assert_eq!(
        blake3::hash(&key).to_hex().as_str(),
        vectors.machine_public_key_blake3
    );
}

#[test]
fn identity_signature_from_zid_0_6_still_verifies_for_its_purpose_only() {
    let vectors = vectors();
    let key = identity_verifying_key(&vectors);
    let message = hex::decode(&vectors.message).unwrap();
    let signature = hex::decode(&vectors.identity_signature).unwrap();

    let verify = |purpose| verify_identity_signature(&key, purpose, &message, &signature);
    assert!(verify(SignaturePurpose::IdentityCreation).is_ok());
    assert!(verify(SignaturePurpose::MachineEnrollment).is_err());
}

#[test]
fn machine_signature_from_zid_0_6_still_verifies_for_its_purpose_only() {
    let vectors = vectors();
    let key = machine_public_key(&vectors);
    let message = hex::decode(&vectors.message).unwrap();
    let signature = hex::decode(&vectors.machine_signature).unwrap();

    let verify = |purpose| verify_machine_signature(&key, purpose, &message, &signature);
    assert!(verify(SignaturePurpose::MachineChallenge).is_ok());
    assert!(verify(SignaturePurpose::RotationApproval).is_err());
}

#[test]
fn shards_written_down_under_zid_0_6_parse_and_combine() {
    let vectors = vectors();
    let shares: Vec<ShamirShare> = vectors
        .shares_hex
        .iter()
        .map(|hex| ShamirShare::from_hex(hex).unwrap())
        .collect();
    let secret = shamir_combine(&shares).unwrap();
    assert_eq!(*secret, neural_key_bytes(&vectors));
}

#[test]
fn shards_stored_as_bytes_under_zid_0_6_parse_and_combine() {
    let vectors = vectors();
    let shares: Vec<ShamirShare> = vectors
        .shares_hex
        .iter()
        .map(|text| ShamirShare::from_bytes(&hex::decode(text).unwrap()).unwrap())
        .collect();
    let secret = shamir_combine(&shares).unwrap();
    assert_eq!(*secret, neural_key_bytes(&vectors));
}

#[test]
fn shards_written_in_upper_case_still_parse() {
    let vectors = vectors();
    let upper = vectors.shares_hex[0].to_uppercase();
    let share = ShamirShare::from_hex(&upper).unwrap();
    assert_eq!(share.to_hex().as_str(), vectors.shares_hex[0]);
}
