//! Listing an identity's sign-in methods and choosing the primary one.
//!
//! Every method is read from the records that decide sign-in, so a listed
//! method is one that works:
//! - email: the identity's email link (`auth_links`) and the addresses in
//!   `email_credentials_by_identity`, each confirmed in `auth_credentials`;
//! - OAuth: `oauth_links_by_identity` → `oauth_links` (see `oauth_index`);
//! - wallet: `wallet_credentials_by_identity`, confirmed in
//!   `wallet_credentials`. That family has hashed keys, so finding an
//!   identity's wallets reads the whole family.
//!
//! Revoked records from earlier releases are not listed.

use uuid::Uuid;
use zid_identity_core::IdentityCore;
use zid_policy::PolicyEngine;
use zid_storage::column_families::{CF_AUTH_LINKS, CF_PRIMARY_AUTH_METHOD};
use zid_storage::Storage;

use super::identity_creation::{auth_link_key, normalize_email};
use super::{
    AuthMethodsService, CF_AUTH_CREDENTIALS, CF_WALLET_CREDENTIALS,
    CF_WALLET_CREDENTIALS_BY_IDENTITY,
};
use crate::credentials::{CredentialInfo, CredentialRef, CredentialType, VerificationMethod};
use crate::{errors::*, types::*};

impl<I, P, S> AuthMethodsService<I, P, S>
where
    I: IdentityCore,
    P: PolicyEngine,
    S: Storage,
{
    /// Every sign-in method of `identity_id`, oldest first, primary marked,
    /// verified ones with how and when (see `verification`).
    pub async fn list_sign_in_methods(&self, identity_id: Uuid) -> Result<Vec<CredentialInfo>> {
        let mut methods = self.sign_in_methods(identity_id).await?;
        if let Some(primary) = self.primary_method(identity_id, &methods).await? {
            for method in &mut methods {
                method.primary = method.reference() == primary;
            }
        }
        self.fill_verifications(identity_id, &mut methods).await?;
        Ok(methods)
    }

    /// Set how and when each verified method was verified: the recorded
    /// row, else (verified by an earlier release) an unknown time and the
    /// proof the method's kind implies.
    async fn fill_verifications(
        &self,
        identity_id: Uuid,
        methods: &mut [CredentialInfo],
    ) -> Result<()> {
        for method in methods.iter_mut().filter(|m| m.verified) {
            let reference = method.reference();
            let recorded = self.verification_of(identity_id, &reference).await?;
            method.verified_at = recorded.map(|r| r.verified_at);
            method.verified_by = recorded
                .map(|r| r.method)
                .or_else(|| VerificationMethod::implied_by(&reference));
        }
        Ok(())
    }

    /// Make `target` the primary method of `identity_id`. Only a verified
    /// method may be primary.
    pub async fn set_primary_sign_in_method(
        &self,
        identity_id: Uuid,
        target: &CredentialRef,
    ) -> Result<CredentialRef> {
        let target = normalize_reference(target)?;
        let methods = self.sign_in_methods(identity_id).await?;
        ensure_listed(&methods, &target)?;
        ensure_verified(&methods, &target)?;
        let primary = target.clone();
        self.update_sign_in_settings(identity_id, move |settings| {
            settings.primary = Some(primary.clone());
            Ok(())
        })
        .await?;
        tracing::info!(%identity_id, method = target.credential_type.as_str(), "Primary sign-in method set");
        Ok(target)
    }

    /// Every sign-in method of `identity_id`, oldest first, none primary.
    pub(super) async fn sign_in_methods(&self, identity_id: Uuid) -> Result<Vec<CredentialInfo>> {
        let mut methods = self.email_methods(identity_id).await?;
        for provider in OAuthProvider::ALL {
            if let Some(found) = self.oauth_link_of(identity_id, provider).await? {
                methods.push(method_info(
                    CredentialRef::oauth(provider),
                    found.link.linked_at,
                    Some(found.link.last_auth_at),
                    true,
                ));
            }
        }
        methods.extend(self.wallet_methods(identity_id).await?);
        methods.sort_by_key(|method| method.created_at);
        Ok(methods)
    }

    /// The identity's email link record, if it has one.
    pub(super) async fn email_link(&self, identity_id: Uuid) -> Result<Option<AuthLinkRecord>> {
        let link_key = auth_link_key(identity_id, AuthMethodType::Email);
        Ok(self.storage.get(CF_AUTH_LINKS, &link_key).await?)
    }

    async fn email_methods(&self, identity_id: Uuid) -> Result<Vec<CredentialInfo>> {
        let mut addresses: Vec<String> = self
            .email_link(identity_id)
            .await?
            .map(|link| link.method_id)
            .into_iter()
            .collect();
        for (_, address) in self.attached_email_rows(identity_id).await? {
            if !addresses.contains(&address) {
                addresses.push(address);
            }
        }
        let mut methods = Vec::with_capacity(addresses.len());
        for address in addresses {
            let credential: Option<EmailCredential> =
                self.storage.get(CF_AUTH_CREDENTIALS, &address).await?;
            if let Some(credential) = credential.filter(|c| c.identity_id == identity_id) {
                methods.push(method_info(
                    CredentialRef::email(&address),
                    credential.created_at,
                    None,
                    credential.email_verified,
                ));
            }
        }
        Ok(methods)
    }

    async fn wallet_methods(&self, identity_id: Uuid) -> Result<Vec<CredentialInfo>> {
        let mut methods = Vec::new();
        for address in self.wallet_addresses(identity_id).await? {
            let credential: Option<WalletCredential> =
                self.storage.get(CF_WALLET_CREDENTIALS, &address).await?;
            let Some(credential) =
                credential.filter(|c| c.identity_id == identity_id && !c.revoked)
            else {
                continue;
            };
            methods.push(method_info(
                CredentialRef::wallet(&address),
                credential.created_at,
                Some(credential.last_used_at),
                true,
            ));
        }
        Ok(methods)
    }

    /// Addresses in the identity's `wallet_credentials_by_identity` rows.
    async fn wallet_addresses(&self, identity_id: Uuid) -> Result<Vec<String>> {
        let prefix = format!("{identity_id}:");
        let rows: Vec<(Vec<u8>, ())> = self
            .storage
            .scan_all(CF_WALLET_CREDENTIALS_BY_IDENTITY)
            .await?;
        Ok(rows
            .iter()
            .filter_map(|(key, _)| decode_string_key(key))
            .filter_map(|key| key.strip_prefix(&prefix).map(str::to_string))
            .collect())
    }

    /// The chosen primary if still linked and verified, else the sign-up
    /// method if still linked, else the oldest method.
    async fn primary_method(
        &self,
        identity_id: Uuid,
        methods: &[CredentialInfo],
    ) -> Result<Option<CredentialRef>> {
        let is_listed = |r: &CredentialRef| methods.iter().any(|m| m.reference() == *r);
        let is_verified =
            |r: &CredentialRef| methods.iter().any(|m| m.reference() == *r && m.verified);
        let settings = self.sign_in_settings(identity_id).await?;
        if let Some(chosen) = settings.primary.filter(|r| is_verified(r)) {
            return Ok(Some(chosen));
        }
        if let Some(sign_up) = self.sign_up_method(identity_id).await? {
            if is_listed(&sign_up) {
                return Ok(Some(sign_up));
            }
        }
        Ok(methods.first().map(CredentialInfo::reference))
    }

    /// The method the identity was created with, from its link record.
    async fn sign_up_method(&self, identity_id: Uuid) -> Result<Option<CredentialRef>> {
        let method_type: Option<AuthMethodType> = self
            .storage
            .get(CF_PRIMARY_AUTH_METHOD, &identity_id)
            .await?;
        let Some(method_type) = method_type else {
            return Ok(None);
        };
        let link_key = auth_link_key(identity_id, method_type);
        let link: Option<AuthLinkRecord> = self.storage.get(CF_AUTH_LINKS, &link_key).await?;
        Ok(link.and_then(|link| reference_of_link(&link)))
    }
}

/// `target` with its identifier in stored form: lowercased email, provider
/// name, lowercased EVM address (Solana addresses are case-sensitive).
pub(super) fn normalize_reference(target: &CredentialRef) -> Result<CredentialRef> {
    let identifier = target.identifier.trim();
    match target.credential_type {
        CredentialType::Email => Ok(CredentialRef::email(&normalize_email(identifier))),
        CredentialType::OAuth => OAuthProvider::parse(identifier)
            .map(CredentialRef::oauth)
            .ok_or_else(|| not_found(target)),
        CredentialType::Wallet if identifier.to_ascii_lowercase().starts_with("0x") => {
            Ok(CredentialRef::wallet(&identifier.to_ascii_lowercase()))
        }
        CredentialType::Wallet => Ok(CredentialRef::wallet(identifier)),
    }
}

/// Fail with [`AuthMethodsError::SignInMethodNotFound`] unless `target` is listed.
pub(super) fn ensure_listed(methods: &[CredentialInfo], target: &CredentialRef) -> Result<()> {
    if methods.iter().any(|m| m.reference() == *target) {
        Ok(())
    } else {
        Err(not_found(target))
    }
}

/// Fail with [`AuthMethodsError::EmailNotVerified`] unless the listed
/// `target` is verified (an address whose link was never opened is not).
fn ensure_verified(methods: &[CredentialInfo], target: &CredentialRef) -> Result<()> {
    if methods
        .iter()
        .any(|m| m.reference() == *target && m.verified)
    {
        Ok(())
    } else {
        Err(AuthMethodsError::EmailNotVerified)
    }
}

/// Whether a verified method other than `target` is listed.
pub(super) fn has_other_verified_method(
    methods: &[CredentialInfo],
    target: &CredentialRef,
) -> bool {
    methods
        .iter()
        .any(|m| m.verified && m.reference() != *target)
}

fn not_found(target: &CredentialRef) -> AuthMethodsError {
    AuthMethodsError::SignInMethodNotFound {
        credential_type: target.credential_type.as_str().to_string(),
        identifier: target.identifier.clone(),
    }
}

fn method_info(
    reference: CredentialRef,
    created_at: u64,
    last_used_at: Option<u64>,
    verified: bool,
) -> CredentialInfo {
    CredentialInfo {
        credential_type: reference.credential_type,
        identifier: reference.identifier,
        created_at,
        last_used_at,
        verified,
        verified_at: None,
        verified_by: None,
        primary: false,
    }
}

/// The method an `auth_links` record stands for, as the API names it.
pub(super) fn reference_of_link(link: &AuthLinkRecord) -> Option<CredentialRef> {
    match link.method_type {
        AuthMethodType::Email => Some(CredentialRef::email(&link.method_id)),
        AuthMethodType::OAuthGoogle => Some(CredentialRef::oauth(OAuthProvider::Google)),
        AuthMethodType::OAuthX => Some(CredentialRef::oauth(OAuthProvider::X)),
        AuthMethodType::OAuthEpic => Some(CredentialRef::oauth(OAuthProvider::EpicGames)),
        AuthMethodType::WalletEvm | AuthMethodType::WalletSolana => {
            Some(CredentialRef::wallet(&link.method_id))
        }
        AuthMethodType::MachineKey => None,
    }
}

/// A `String` key as scans return it: bincode's little-endian u64 length
/// followed by the UTF-8 bytes. `None` for anything else.
fn decode_string_key(key: &[u8]) -> Option<String> {
    let (length, text) = key.split_at_checked(8)?;
    let length = u64::from_le_bytes(length.try_into().ok()?);
    if u64::try_from(text.len()).ok()? != length {
        return None;
    }
    String::from_utf8(text.to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use super::decode_string_key;

    #[test]
    fn decodes_bincode_string_keys() {
        let mut key = 5u64.to_le_bytes().to_vec();
        key.extend_from_slice(b"ab:cd");
        assert_eq!(decode_string_key(&key).as_deref(), Some("ab:cd"));
        assert_eq!(decode_string_key(&key[..9]), None);
        assert_eq!(decode_string_key(b"short"), None);
    }
}
