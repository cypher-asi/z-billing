---
name: Hash auth_credentials keys
overview: Store CF_AUTH_CREDENTIALS under keyed hashes like the other identifier-keyed column families, and convert existing plain-key rows once at startup with an idempotent, concurrency-safe migration.
created_at: 2026-12-09T02:04:04Z
author: 5a1c9655e7f907af40187c359af62f6f18b92b7fc2987e0c649bc86c8c4b0ca6
model: claude/claude-opus-5-5
machine: aura-rus739-5a1c
todos:
- id: cf
  content: Add CF_AUTH_CREDENTIALS to hashed list, legacy list and CF_STORAGE_MIGRATIONS
  status: pending
- id: codec
  content: 'Codec: classify rows as legacy or current'
  status: pending
- id: migrate
  content: key_migration module + call from EncryptedStorage::postgres
  status: pending
- id: tests
  content: Tests for migration (memory + postgres)
  status: pending
- id: ship
  content: fmt, clippy, tests, changelog, git_ship
  status: pending
---

# Hash auth_credentials keys

Store CF_AUTH_CREDENTIALS under keyed hashes like the other identifier-keyed column families, and convert existing plain-key rows once at startup with an idempotent, concurrency-safe migration.

## Todos

- [ ] Add CF_AUTH_CREDENTIALS to hashed list, legacy list and CF_STORAGE_MIGRATIONS
- [ ] Codec: classify rows as legacy or current
- [ ] key_migration module + call from EncryptedStorage::postgres
- [ ] Tests for migration (memory + postgres)
- [ ] fmt, clippy, tests, changelog, git_ship

<!-- end of generated header: edit below -->

## Change

- Add `CF_AUTH_CREDENTIALS` to `HASHED_KEY_COLUMN_FAMILIES`; fix its doc (key is the lowercased email). Lookups by email keep working because `EncryptedStorage` hashes the key on every get/put/exists/batch op.
- Add `LEGACY_PLAIN_KEY_COLUMN_FAMILIES = [CF_AUTH_CREDENTIALS]` (hashed families that once held plain keys) and a new plain column family `CF_STORAGE_MIGRATIONS` for completion markers.

## Migration (`zid-storage/src/key_migration.rs`)

`EncryptedStorage::migrate_legacy_keys()` runs for each legacy family unless its marker row exists:

- Scan the family on the backend. A row is current when its plaintext splits as `len || key || value` and `HMAC(cf, key)` equals the stored key; anything else is a legacy row whose stored key is the plain key (both formats share the same AAD, so the HMAC check is the definitive test).
- For a legacy row: seal it in hashed form, `put_if_absent` under the hashed key (a hashed row written since the deploy is newer and wins), then delete the plain row. Crash between the two leaves both; the next run finishes it.
- After a clean pass, write the marker so later cold starts cost one point lookup instead of a full scan.
- Concurrent instances may both run it; every step is idempotent.

`EncryptedStorage::postgres` runs it right after connecting, so no instance serves requests before rows are converted. RocksDB storage keeps its plain format and is unaffected.

## Tests

Memory-backend tests (and a Postgres variant via the shared conformance helpers): legacy rows written in the old format become readable by email, plain email no longer in backend keys, already-hashed rows untouched, newer hashed row wins over a legacy one, second run is a no-op, marker skips the scan. Codec unit test for legacy classification.
