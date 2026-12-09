---
name: 'Managed key separation (REV91 #8)'
overview: Give every managed identity a random, wrapped signing key, derive one key per purpose from the master in a single place, migrate existing managed identities and JWT keys on startup, and remove the master from every service.
created_at: 2026-12-09T03:21:00Z
author: f944d146977968c089a735cde7a5f0c09a0c745aed2075d819a1d4100e0ca9ff
model: claude/claude-opus-5-5
machine: aura-rus752-f944
todos:
- id: storage-cf
  content: Add CF_MANAGED_IDENTITY_KEYS column family
  status: pending
- id: managed-keys
  content: 'managed_keys.rs: keyring, record, seal/open, staging, managed_signing_key, migration + tests'
  status: pending
- id: methods
  content: Remove master from AuthMethodsService and params; random virtual machine keys; drop legacy derivation in zid-crypto
  status: pending
- id: sessions
  content: SessionService uses token signing key; rotate legacy JWT keys at initialize + tests
  status: pending
- id: server
  content: service_keys.rs in zid-server; wire state.rs, opaque_setup, startup migration + tests
  status: pending
- id: verify
  content: fmt, clippy, tests incl Postgres, prove-local.sh, changelog, ship
  status: pending
---

# Managed key separation (REV91 #8)

Give every managed identity a random, wrapped signing key, derive one key per purpose from the master in a single place, migrate existing managed identities and JWT keys on startup, and remove the master from every service.

## Todos

- [ ] Add CF_MANAGED_IDENTITY_KEYS column family
- [ ] managed_keys.rs: keyring, record, seal/open, staging, managed_signing_key, migration + tests
- [ ] Remove master from AuthMethodsService and params; random virtual machine keys; drop legacy derivation in zid-crypto
- [ ] SessionService uses token signing key; rotate legacy JWT keys at initialize + tests
- [ ] service_keys.rs in zid-server; wire state.rs, opaque_setup, startup migration + tests
- [ ] fmt, clippy, tests incl Postgres, prove-local.sh, changelog, ship

<!-- end of generated header: edit below -->

## Key hierarchy

A new `zid-server/src/service_keys.rs` holds the only copy of `SERVICE_MASTER_KEY` and hands out purpose keys:

- Storage: `StorageCipher::from_master_key` (HKDF with the storage salt and versioned labels). Unchanged bytes, so no record is re-encrypted or re-hashed.
- OPAQUE ServerSetup KEK: `HKDF(master, "cypher:opaque:server-setup-kek:v1")`. Unchanged bytes, so the stored setup and every registration keep working. `load_or_generate_opaque_setup` takes the KEK, not the master.
- Token signing: `HKDF(master, "zid:service-keys:token-signing:v1")`. New. `SessionService` gets this key instead of the master.
- Managed identity key wrapping: `HKDF(master, "zid:service-keys:managed-identity-wrap:v1")`, held in a versioned `ManagedKeyring`. New.

## Managed identity keys

- `zid-identity-core/src/service/managed_keys.rs`: `ManagedKeyring` (version to key, current version for writes) and the stored `ManagedIdentityKey` record: random 32-byte ML-DSA seed sealed with XChaCha20-Poly1305 under the wrap key, AAD bound to identity id and wrap version, plus the public key. Stored in a new column family `managed_identity_keys`, which the storage layer seals again.
- `stage_managed_identity` generates the random key and stages its record in the same batch as the identity. The virtual machine key is random as well (its private key was never used).
- `IdentityCoreService::managed_signing_key(identity_id)` returns the identity's signing key (creating one for a not yet migrated identity), for the later upgrade-signing task.
- `migrate_managed_identity_keys()` runs at server start: for each managed identity without a key record it stores a random key with `put_if_absent` and swaps the identity's public key to it with compare-and-swap. A completion marker in `storage_migrations` makes later starts one lookup. Old keys were derived from the master and public data and their private halves were never used to sign anything, so replacing them breaks nothing; logins never touch the ISK.
- `CreateManagedIdentityParams` and `AuthMethodsService` no longer take the master key; `derive_managed_identity_signing_keypair` is deleted.

## JWT keys

`SessionService::initialize` checks the active signing key decrypts with the token signing key. A key sealed under the old master derivation is marked `Rotating` (it keeps verifying tokens already issued for at least the access-token lifetime plus an hour) and a new epoch is created from the token signing key. Seeds stay deterministic per epoch, so instances starting together produce the same key.

## Rotation

Managed key records carry their wrap version and the keyring can hold retired versions, so a wrap-key rotation only needs a new label and a re-wrap pass. JWT keys already rotate by epoch. Rotating the storage keys or the OPAQUE setup would rewrite every record or invalidate every password, so they stay as they are.

## Byte-slice panic

The `method_id[..20]` slice was already removed on main; the remaining `hash[..16]` copies in `managed.rs` become fixed-size array conversions.

## Tests

Unit tests: purpose keys differ from each other and from the master; wrong keyring cannot open a managed key; a staged identity's key signs and verifies against its public key; migration re-keys a legacy managed identity once and is idempotent; legacy JWT key gets rotated and its old tokens still verify. Postgres test for the migration. Then fmt, clippy -D warnings, workspace tests and `./scripts/prove-local.sh`.
