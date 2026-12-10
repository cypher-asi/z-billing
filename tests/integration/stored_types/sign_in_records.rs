//! Sign-in method records: attached email index, sign-in settings and
//! verification records.

use uuid::Uuid;
use zid_methods::oauth::OAuthProvider;
use zid_methods::{CredentialRef, MethodVerification, SignInSettings, VerificationMethod};
use zid_storage::{
    CF_EMAIL_CREDENTIALS_BY_IDENTITY, CF_SIGN_IN_SETTINGS, CF_SIGN_IN_VERIFICATIONS,
};

use super::harness::{Db, Write};
use super::samples::{EMAIL, WALLET};

/// Attaching an email writes `(identity_id, entry_id) → address` in the
/// attach batch; the address must only appear sealed.
#[tokio::test]
async fn attached_email_index_records() {
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    let cf = CF_EMAIL_CREDENTIALS_BY_IDENTITY;
    let key = (identity_id, Uuid::new_v4());
    let other = (Uuid::new_v4(), Uuid::new_v4());
    let address = EMAIL.to_string();
    db.round_trip(cf, &key, &address, Write::Batch, EMAIL.as_bytes())
        .await;
    db.round_trip(cf, &other, &address, Write::Batch, EMAIL.as_bytes())
        .await;
    db.assert_prefix::<_, _, String>(cf, &identity_id, &key, &other)
        .await;
}

/// Set-primary and removal update the settings row by compare-and-swap,
/// first creating it with `put_if_absent`.
#[tokio::test]
async fn sign_in_settings_records() {
    let db = Db::new().await;
    let identity_id = Uuid::new_v4();
    let settings = SignInSettings {
        primary: Some(CredentialRef::wallet(WALLET)),
        removal_lease_until: Some(1_700_000_030),
    };
    let cf = CF_SIGN_IN_SETTINGS;
    db.round_trip(
        cf,
        &identity_id,
        &settings,
        Write::PutIfAbsent,
        WALLET.as_bytes(),
    )
    .await;
}

/// Verifying a method stages `"{identity}:{type}:{identifier}" →
/// MethodVerification` with the method; the key holds the address, so it
/// must be stored hashed and the address only appear sealed.
#[tokio::test]
async fn sign_in_verification_records() {
    let db = Db::new().await;
    let cf = CF_SIGN_IN_VERIFICATIONS;
    let key = format!("{}:email:{EMAIL}", Uuid::new_v4());
    let record = MethodVerification {
        method: VerificationMethod::EmailLink,
        verified_at: 1_700_000_040,
    };
    db.round_trip(cf, &key, &record, Write::Batch, EMAIL.as_bytes())
        .await;
    let oauth_key = format!("{}:oauth:epic", Uuid::new_v4());
    let oauth = MethodVerification {
        method: VerificationMethod::OAuth(OAuthProvider::EpicGames),
        verified_at: 1_700_000_050,
    };
    db.round_trip(cf, &oauth_key, &oauth, Write::Put, EMAIL.as_bytes())
        .await;
}
