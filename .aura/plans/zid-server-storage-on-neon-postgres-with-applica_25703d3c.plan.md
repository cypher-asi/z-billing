---
name: zid-server storage on Neon Postgres with application-level encryption
overview: Replace RocksDB in zid-storage/zid-server with a Postgres backend (sqlx, TLS, serverless pool, embedded migrations under an advisory lock) behind an encryption layer that seals every value with XChaCha20-Poly1305 and hashes sensitive lookup keys with HMAC-SHA256, both keyed from SERVICE_MASTER_KEY.
created_at: 2026-12-08T23:11:29Z
author: b59598a19eb5dad527f12a01bb8b02daed46a5bb72c5cebddd5372ca70042631
model: claude/claude-opus-5-5
machine: aura-rus728-b595
todos:
- id: storage-core
  content: 'zid-storage: cipher, codec, KvBackend, EncryptedStorage, memory backend; remove RocksDB'
  status: pending
- id: postgres
  content: Postgres backend, config, TLS policy, pool, migrations, testing helper
  status: pending
- id: callers
  content: Switch all crates' tests and zid-server state/config/lib to EncryptedStorage; OPAQUE put_if_absent; signing keys scan_all
  status: pending
- id: tests
  content: 'Postgres tests: backend, plaintext checks, round trip of every stored type, integration tests on Postgres'
  status: pending
- id: verify
  content: fmt, clippy -D warnings, full tests, line limits; message RUS727; ship
  status: pending
---

# zid-server storage on Neon Postgres with application-level encryption

Replace RocksDB in zid-storage/zid-server with a Postgres backend (sqlx, TLS, serverless pool, embedded migrations under an advisory lock) behind an encryption layer that seals every value with XChaCha20-Poly1305 and hashes sensitive lookup keys with HMAC-SHA256, both keyed from SERVICE_MASTER_KEY.

## Todos

- [ ] zid-storage: cipher, codec, KvBackend, EncryptedStorage, memory backend; remove RocksDB
- [ ] Postgres backend, config, TLS policy, pool, migrations, testing helper
- [ ] Switch all crates' tests and zid-server state/config/lib to EncryptedStorage; OPAQUE put_if_absent; signing keys scan_all
- [ ] Postgres tests: backend, plaintext checks, round trip of every stored type, integration tests on Postgres
- [ ] fmt, clippy -D warnings, full tests, line limits; message RUS727; ship

<!-- end of generated header: edit below -->

## Shape

The `Storage` trait stays as it is (plus an atomic `put_if_absent`), so the services in identity-core, sessions, methods, policy and integrations keep their code. Under it:

- `KvBackend`: an object-safe byte store (get, put, put_if_absent, delete, exists, scan_prefix, atomic write_batch).
- `PostgresBackend` (sqlx 0.8, rustls + webpki roots): one table `zid_kv(cf, key, value, updated_at)` with primary key `(cf, key)`. Prefix scans become `key >= prefix AND key < successor(prefix)`. Bytea ordering is bytewise, the same as RocksDB.
- `MemoryBackend`: in-memory, with an optional encrypted snapshot file. Unit tests and the desktop app's embedded server (`serve_embedded`) use it, so `zid-bin` keeps working without Postgres.
- `EncryptedStorage`: implements `Storage` over any backend. It does all the encryption, so neither backend ever sees plaintext values.

## Encryption design (documented in zid-storage module docs)

- Keys come from `SERVICE_MASTER_KEY` through HKDF-SHA256 with a fixed salt and versioned info strings: one value key per key id (`zid:storage:value-aead:v{id}`) and one lookup key (`zid:storage:lookup-hmac:v1`).
- Every value is sealed with XChaCha20-Poly1305 using a random 24-byte nonce. Envelope: `format(1) || key_id(u32 BE) || nonce(24) || ciphertext+tag`. The AAD binds the format, key id, column family and stored key, so a row can't be moved to another key.
- Column families whose keys carry user identifiers are stored under `HMAC-SHA256(lookup_key, cf || key)`, and the original key goes inside the sealed value so scans still return it. These are auth_links_by_method (emails), oauth_links (provider user ids), wallet_credentials, wallet_credentials_by_identity and rate_limits (IPs). UUID and hash keys stay plain so prefix scans stay index range scans.
- Rotation: the cipher holds a keyring. Writes use the current key id and reads pick the key by the id in the envelope, so older keys can be kept for decryption only.

## Postgres connection and migrations

- `DATABASE_URL` (pooled) feeds the pool. Hosts other than loopback always get `sslmode=verify-full`. Plain connections are allowed only to loopback hosts, for local dev and tests.
- Pool for serverless: max 5 connections (`DATABASE_POOL_MAX_CONNECTIONS`), min 0, a short idle timeout and max lifetime, an acquire timeout, statement cache off (safe behind PgBouncer transaction mode), and a timeout on every operation.
- Migrations live in `crates/zid-storage/migrations` and are embedded with `sqlx::migrate!`. On start they run over `DATABASE_URL_UNPOOLED` (falling back to `DATABASE_URL`, refused if that host is a Neon `-pooler`) under sqlx's Postgres advisory lock, so instances starting at once are safe. `DATABASE_MIGRATE_ON_START=false` turns this off.
- The OPAQUE ServerSetup is created with `put_if_absent` and then read back, so instances racing on first boot agree on one setup. Signing-key load uses `scan_all`, which fixes the empty-prefix bug that added a new signing-key row on every cold start.

## Tests

- Unit tests: cipher (round trip, tamper, wrong cf/key, rotation), codec (hashed keys, prefix over hashed cf), and memory backend with persistence.
- `zid_storage::testing` (feature `testing`) gives a fresh Postgres database per test: from `ZID_TEST_DATABASE_URL`, or else from a reused local Docker container `zid-test-postgres`. No Neon account is needed.
- Postgres backend tests cover get, put, delete, prefix, batch atomicity, put_if_absent, concurrent migrations, and raw-row checks that values and hashed keys aren't plaintext.
- The `tests/` crate gets a round-trip test of every stored type through Postgres. The existing integration tests (policy_engine, recovery_enrollment, ignored HTTP ones) run against Postgres.

## Coordination

RUS727 owns `main.rs` and `vercel.json`. I tell it that `Config::from_env` now reads the DATABASE_* vars, that `AppState::new` connects and migrates, and that `DATABASE_PATH` must be dropped from the help text.
