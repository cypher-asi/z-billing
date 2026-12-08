//! What a device keeps on disk for its identity.
//!
//! Every device stores its own device root, encrypted under a KEK derived
//! from the passphrase (`kek_salt`); the machine key is rebuilt from it at
//! each login, so login needs only the passphrase. Only a device that created
//! or recovered the identity also holds two Neural Shards ([`StoredShards`],
//! encrypted under the same KEK). An enrolled device holds none and needs
//! three user shards for any identity-key action.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct StoredCredentials {
    #[serde(with = "hex_serde")]
    pub kek_salt: Vec<u8>,
    /// This device's root, encrypted; the machine key is derived from it.
    #[serde(with = "hex_serde")]
    pub encrypted_device_root: Vec<u8>,
    #[serde(with = "hex_serde")]
    pub device_root_nonce: Vec<u8>,
    /// Two encrypted Neural Shards; `None` on an enrolled device.
    pub shards: Option<StoredShards>,
    pub identity_id: Uuid,
    pub machine_id: Uuid,
    /// Unknown on an enrolled device.
    pub identity_signing_public_key: Option<String>,
    /// Encoded machine public key (hex)
    pub machine_public_key: String,
    pub device_name: String,
    pub device_platform: String,
}

/// The two device-held Neural Shards, encrypted under the passphrase KEK.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct StoredShards {
    #[serde(with = "hex_serde")]
    pub encrypted_shard_1: Vec<u8>,
    #[serde(with = "hex_serde")]
    pub encrypted_shard_2: Vec<u8>,
    #[serde(with = "hex_serde")]
    pub shards_nonce: Vec<u8>,
    #[serde(with = "hex_serde")]
    pub neural_key_commitment: Vec<u8>,
}

mod hex_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&hex::encode(bytes))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        hex::decode(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials(shards: Option<StoredShards>) -> StoredCredentials {
        StoredCredentials {
            kek_salt: vec![1; 32],
            encrypted_device_root: vec![2; 48],
            device_root_nonce: vec![3; 24],
            shards,
            identity_id: Uuid::new_v4(),
            machine_id: Uuid::new_v4(),
            identity_signing_public_key: None,
            machine_public_key: "ab".into(),
            device_name: "Desktop App".into(),
            device_platform: "linux".into(),
        }
    }

    #[test]
    fn credentials_round_trip_with_and_without_shards() {
        let shards = StoredShards {
            encrypted_shard_1: vec![4; 40],
            encrypted_shard_2: vec![5; 40],
            shards_nonce: vec![6; 24],
            neural_key_commitment: vec![7; 32],
        };
        for creds in [credentials(Some(shards)), credentials(None)] {
            let json = serde_json::to_string(&creds).unwrap();
            let back: StoredCredentials = serde_json::from_str(&json).unwrap();
            assert_eq!(back.identity_id, creds.identity_id);
            assert_eq!(back.encrypted_device_root, creds.encrypted_device_root);
            assert_eq!(back.shards.is_some(), creds.shards.is_some());
            if let (Some(a), Some(b)) = (&back.shards, &creds.shards) {
                assert_eq!(a.encrypted_shard_1, b.encrypted_shard_1);
                assert_eq!(a.neural_key_commitment, b.neural_key_commitment);
            }
        }
    }
}
