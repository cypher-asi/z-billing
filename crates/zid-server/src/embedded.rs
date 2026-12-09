//! The identity server embedded in the desktop app (and in tests).
//!
//! Only built with the `rocksdb` feature: the embedded server keeps its
//! records in a local RocksDB directory so the desktop app works offline.

use std::net::SocketAddr;
use std::path::PathBuf;

use crate::{config, embedded_config, serve};

/// Start the identity server as an embedded service within the current process.
///
/// Persists a service master key in `data_dir` so auth tokens survive app restarts.
/// Does NOT initialize tracing — the caller is expected to have done that already.
pub async fn start_embedded(bind_address: SocketAddr, data_dir: PathBuf) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(bind_address).await?;
    serve_embedded(listener, data_dir).await
}

/// Serve the embedded identity server on a listener the caller has bound.
///
/// Records are kept in a RocksDB directory in `data_dir`, so the desktop app
/// works offline; the hosted server uses Postgres (see [`config::StorageConfig`]).
/// Lets tests bind port 0 and learn the address before serving.
pub async fn serve_embedded(
    listener: tokio::net::TcpListener,
    data_dir: PathBuf,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(&data_dir)?;
    let service_master_key = load_or_generate_key(&data_dir.join("server_master.key"))?;
    let storage = config::StorageConfig::RocksDb(data_dir.join("identity.db"));
    let config = embedded_config(listener.local_addr()?, service_master_key, storage);
    serve(listener, config).await
}

fn load_or_generate_key(key_path: &std::path::Path) -> anyhow::Result<[u8; 32]> {
    if key_path.exists() {
        let hex_str = std::fs::read_to_string(key_path)?;
        let hex_str = hex_str.trim();
        let bytes = hex::decode(hex_str)?;
        anyhow::ensure!(bytes.len() == 32, "Stored server key must be 32 bytes");
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes);
        Ok(key)
    } else {
        use rand::RngCore;
        let mut key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut key);
        std::fs::write(key_path, hex::encode(key))?;
        Ok(key)
    }
}
