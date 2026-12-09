//! API keys: how integration services authenticate.
//!
//! A key is `zid_sk_` followed by base64url of 32 random bytes. It is shown
//! once, when issued; storage keeps only `SHA-256(secret)`, which the
//! hashed-key column family hashes again with the server's lookup key, so a
//! database dump reveals neither the secret nor a value to look it up by.
//! Lookup is one point read of that hash.
//!
//! Rotation issues a new key and lets every older key of the service expire
//! after a grace period of at most [`MAX_KEY_GRACE_SECS`]. A revoked service
//! is refused whatever key it presents.

use crate::types::{ApiKeyRecord, IntegrationService};
use crate::{Error, Result};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zid_crypto::{base64_url_decode, base64_url_encode, current_timestamp, generate_random_bytes};
use zid_storage::column_families::{
    CF_INTEGRATION_API_KEYS, CF_INTEGRATION_API_KEYS_BY_SERVICE, CF_INTEGRATION_SERVICES,
};
use zid_storage::traits::BatchExt;
use zid_storage::Storage;

use super::IntegrationsService;

/// Prefix of every integration API key.
pub const API_KEY_PREFIX: &str = "zid_sk_";

/// Longest time an old key stays valid after a rotation (24 h).
pub const MAX_KEY_GRACE_SECS: u64 = 86_400;

const SECRET_BYTES: usize = 32;

/// Storage key of an API key: SHA-256 of the whole presented string. The
/// secret has 256 random bits, so no salt or slow hash is needed.
fn key_hash(api_key: &str) -> [u8; 32] {
    Sha256::digest(api_key.as_bytes()).into()
}

/// Whether `api_key` has the shape of an issued key; anything else is
/// refused before touching storage.
fn well_formed(api_key: &str) -> bool {
    api_key
        .strip_prefix(API_KEY_PREFIX)
        .and_then(|encoded| base64_url_decode(encoded).ok())
        .is_some_and(|bytes| bytes.len() == SECRET_BYTES)
}

impl<S: Storage + 'static> IntegrationsService<S> {
    /// Issue a new API key for `service_id` and return it (the only time it
    /// is visible). Older keys of the service stay valid for `grace_secs`
    /// (capped at [`MAX_KEY_GRACE_SECS`]); `0` ends them now.
    pub async fn issue_api_key(&self, service_id: Uuid, grace_secs: u64) -> Result<String> {
        let service = self.service_record(service_id).await?;
        if service.revoked {
            return Err(Error::ServiceRevoked);
        }
        let now = current_timestamp();
        let old_keys_end = now.saturating_add(grace_secs.min(MAX_KEY_GRACE_SECS));
        let api_key = format!(
            "{API_KEY_PREFIX}{}",
            base64_url_encode(&generate_random_bytes::<SECRET_BYTES>())
        );
        let record = ApiKeyRecord {
            service_id,
            key_id: Uuid::new_v4(),
            created_at: now,
            expires_at: None,
        };
        let mut batch = self.storage.batch();
        for (hash, mut old) in self.service_keys(service_id).await? {
            if old.expires_at.is_none_or(|end| end > old_keys_end) {
                old.expires_at = Some(old_keys_end);
                batch.put(CF_INTEGRATION_API_KEYS, &hash, &old)?;
            }
        }
        let hash = key_hash(&api_key);
        batch.put(CF_INTEGRATION_API_KEYS, &hash, &record)?;
        let index_key = (service_id, record.key_id);
        batch.put(CF_INTEGRATION_API_KEYS_BY_SERVICE, &index_key, &hash)?;
        batch.commit().await?;
        tracing::info!(%service_id, key_id = %record.key_id, "Issued integration API key");
        Ok(api_key)
    }

    /// The service `api_key` authenticates: refused when the key is unknown,
    /// malformed or expired, or the service is revoked.
    pub async fn authenticate_api_key(&self, api_key: &str) -> Result<IntegrationService> {
        if !well_formed(api_key) {
            return Err(Error::InvalidApiKey);
        }
        let record: ApiKeyRecord = self
            .storage
            .get(CF_INTEGRATION_API_KEYS, &key_hash(api_key))
            .await?
            .ok_or(Error::InvalidApiKey)?;
        if record
            .expires_at
            .is_some_and(|end| end <= current_timestamp())
        {
            return Err(Error::InvalidApiKey);
        }
        let service = self.service_record(record.service_id).await?;
        if service.revoked {
            return Err(Error::ServiceRevoked);
        }
        Ok(service)
    }

    async fn service_record(&self, service_id: Uuid) -> Result<IntegrationService> {
        self.storage
            .get(CF_INTEGRATION_SERVICES, &service_id.as_bytes())
            .await?
            .ok_or(Error::UnknownService)
    }

    /// Every stored key of `service_id`: (hash, record).
    async fn service_keys(&self, service_id: Uuid) -> Result<Vec<([u8; 32], ApiKeyRecord)>> {
        let index: Vec<(Vec<u8>, [u8; 32])> = self
            .storage
            .get_by_prefix(CF_INTEGRATION_API_KEYS_BY_SERVICE, &service_id)
            .await?;
        let mut keys = Vec::with_capacity(index.len());
        for (_, hash) in index {
            let record: Option<ApiKeyRecord> =
                self.storage.get(CF_INTEGRATION_API_KEYS, &hash).await?;
            if let Some(record) = record {
                keys.push((hash, record));
            }
        }
        Ok(keys)
    }
}

#[cfg(test)]
#[path = "api_keys_tests.rs"]
mod tests;
