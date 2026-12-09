---
name: Fix session revocation and refresh-token reuse
overview: Make revoke-all and token-family revocation find the rows they index, revoke the session on refresh-token reuse, and make marking a refresh token used an atomic compare-and-swap, with Postgres-backed tests.
created_at: 2026-12-09T02:01:51Z
author: 0f9405e88a74e782bc0f142ddd80c0309ce41d763b304887a81609162409ca98
model: claude/claude-opus-5-5
machine: aura-rus735-0f94
todos:
- id: cas
  content: Add compare_and_swap to KvBackend (memory, Postgres) and Storage (Encrypted, RocksDB, Any) with conformance tests
  status: pending
- id: index
  content: Add index_keys module with layouts, prefixes and parsers; use in create_session and generate_refresh_token
  status: pending
- id: revocation
  content: Move revocation into revocation.rs; fix revoke-all, family revocation, reuse handler revokes session
  status: pending
- id: refresh
  content: Refresh uses CAS to mark token used; CAS loser goes to reuse path
  status: pending
- id: tests
  content: Postgres tests for revoke-all, reuse cut-off, concurrent refresh, legacy rows
  status: pending
- id: ship
  content: fmt, clippy -D warnings, tests; git_ship
  status: pending
---

# Fix session revocation and refresh-token reuse

Make revoke-all and token-family revocation find the rows they index, revoke the session on refresh-token reuse, and make marking a refresh token used an atomic compare-and-swap, with Postgres-backed tests.

## Todos

- [ ] Add compare_and_swap to KvBackend (memory, Postgres) and Storage (Encrypted, RocksDB, Any) with conformance tests
- [ ] Add index_keys module with layouts, prefixes and parsers; use in create_session and generate_refresh_token
- [ ] Move revocation into revocation.rs; fix revoke-all, family revocation, reuse handler revokes session
- [ ] Refresh uses CAS to mark token used; CAS loser goes to reuse path
- [ ] Postgres tests for revoke-all, reuse cut-off, concurrent refresh, legacy rows
- [ ] fmt, clippy -D warnings, tests; git_ship

<!-- end of generated header: edit below -->

## Root cause

Index keys are written as a bincode `Vec<u8>` (8-byte LE length, then the bytes) but searched with a `Uuid` prefix (8-byte length 16, then 16 bytes), so the length prefixes never match. The parsers also slice the wrong offsets, and the family scan read the token hash from the key instead of the row value.

## Index layouts (no migration)

A new private `service/index_keys.rs` owns both layouts and keeps the on-disk format of the live Neon rows unchanged:

- `sessions_by_identity`: key = bincode of a 32-byte Vec = `32u64 LE || identity || session`. Search prefix = `(32u64, identity bytes)`; session id = bytes 24..40.
- `refresh_tokens_by_family`: key = bincode of a 20-byte Vec = `20u64 LE || family || generation BE`; value = token hash. Search prefix = `(20u64, family bytes)`.

Because writes keep the existing layout, existing stored sessions and tokens are found with no data migration. A test writes a row in the exact legacy byte form and checks it is found.

## Atomic conditional update

- `KvBackend::compare_and_swap(cf, key, expected, new) -> bool`: Postgres `UPDATE ... WHERE cf=$1 AND key=$2 AND value=$3`; memory under its lock. Sealed values carry a random nonce, so comparing sealed bytes is an exact version check.
- `Storage::compare_and_swap(cf, key, expected: &V, new: &V) -> bool`: `EncryptedStorage` opens the current row, compares plaintext with `expected`, then swaps the sealed bytes it read; RocksDB does it under its insert lock; `AnyStorage` forwards.

## Session service

- Refresh: read record, reject if used (reuse), validate, then CAS `used=false -> used=true`. Losing the CAS re-reads the record and goes down the reuse path, so exactly one concurrent refresh wins.
- Reuse handler: revokes the session (`revoked_reason` set) and the whole family, then publishes the event with the real identity id. Session revocation is what kills the attacker's newer access tokens (introspection checks it) and refresh tokens (refresh checks it); family revocation also marks every family token `revoked` and `used`.
- Family revocation updates each token record via CAS with a short retry.
- Revoke-all uses the fixed prefix and parser; already-revoked sessions are skipped quietly.
- Revocation code moves to `service/revocation.rs` to keep files under 500 lines.

## Tests (Postgres via `zid_storage::testing`)

zid-sessions gains a dev-dependency on `zid-storage` with feature `testing`. New tests in `tests/revocation.rs` run on Postgres: revoke-all revokes every session and their access tokens go inactive; reuse revokes session and family so the attacker's newer access and refresh tokens fail; N concurrent refreshes yield exactly one success; a legacy-layout index row is found. Storage conformance gets `check_compare_and_swap` for memory, RocksDB and Postgres.

## Decisions

- Keep the existing key layouts rather than introducing new ones: no migration and no dual reads.
- The loser of a concurrent refresh is treated as reuse (session revoked), matching standard refresh-token rotation semantics; a racing attacker and a racing client cannot be told apart.
