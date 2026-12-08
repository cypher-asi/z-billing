---
name: Recovery and enrollment on zid 0.6.0
overview: Make session-less recovery (authorized by an identity-key signature, keeping the identity ID) and per-device-root machine enrollment (new machine logs in with passphrase only) work end to end in the server, the CLI and the desktop app, with integration tests.
created_at: 2026-12-08T20:24:22Z
author: ac0bf40abc199f1b7b5cb139faae9bc39eb56cd719a455ba26588709bd74e385
model: claude/claude-opus-5-5
machine: aura-rus720-ac0b
todos:
- id: crypto
  content: 'zid-crypto: IdentityRecovery purpose, recovery message, MachineEnrollmentRequest token + fingerprint, tests'
  status: pending
- id: core
  content: 'identity-core: RecoveryRequest, recover_identity in service/recovery.rs, errors, unit tests'
  status: pending
- id: server
  content: 'zid-server: session-less recovery endpoint, error mapping, serve-on-listener helper'
  status: pending
- id: cli
  content: 'zid-client: recover with identity proof, request-enrollment, enroll-machine from token, optional shards, flow tests'
  status: pending
- id: desktop
  content: 'zid-bin: recovery with identity ID, join-device onboarding, enroll dialog from token, optional shards, flow tests'
  status: pending
- id: itests
  content: 'tests crate: recovery w/o session (ID kept, bad/replayed sig rejected), enrollment + passphrase-only login'
  status: pending
- id: ship
  content: fmt, clippy -D warnings, cargo test --all --all-features, ship
  status: pending
---

# Recovery and enrollment on zid 0.6.0

Make session-less recovery (authorized by an identity-key signature, keeping the identity ID) and per-device-root machine enrollment (new machine logs in with passphrase only) work end to end in the server, the CLI and the desktop app, with integration tests.

## Todos

- [ ] zid-crypto: IdentityRecovery purpose, recovery message, MachineEnrollmentRequest token + fingerprint, tests
- [ ] identity-core: RecoveryRequest, recover_identity in service/recovery.rs, errors, unit tests
- [ ] zid-server: session-less recovery endpoint, error mapping, serve-on-listener helper
- [ ] zid-client: recover with identity proof, request-enrollment, enroll-machine from token, optional shards, flow tests
- [ ] zid-bin: recovery with identity ID, join-device onboarding, enroll dialog from token, optional shards, flow tests
- [ ] tests crate: recovery w/o session (ID kept, bad/replayed sig rejected), enrollment + passphrase-only login
- [ ] fmt, clippy -D warnings, cargo test --all --all-features, ship

<!-- end of generated header: edit below -->

## Starting point

q1 (`aura/zid-from-github-local-override-for-dev-rus717`) has not landed, so this branch is built on top of it.

## Protocol (zid-crypto)

- New purpose `SignaturePurpose::IdentityRecovery` (identity role, `zauth-identity-recovery`). `RecoveryApproval` goes away: approvals from existing machines are replaced by proof of the identity key, so a lost device is not needed.
- `canonicalize_recovery_message(identity_id, machine_id, machine_public_key, capabilities, timestamp, nonce)`; the client signs it with the identity key rebuilt from its shards.
- `MachineEnrollmentRequest`: what a new machine hands to an existing one (identity_id, machine_id, machine public key, capabilities, device name/platform) as a single-line token `zidenroll1.<base64url(json)>`, plus a short fingerprint of the public key that both sides display. Parsing validates the public key strictly.

## Server

- `IdentityCore::recover_identity(RecoveryRequest)` in a new `service/recovery.rs` (ceremonies.rs is at its size limit). Checks: identity exists, self-sovereign, Active; timestamp within 5 minutes; signature verifies against the stored identity verifying key; nonce unused; machine id new. One atomic batch writes the new machine, revokes every other active machine of the identity and records the nonce in `used_nonces` (cleaned up by the existing task). MachineRevoked events are published afterwards. A mutex serialises recoveries so two copies of one request can't both pass the nonce check.
- `POST /v1/identity/recovery` drops `AuthenticatedUser` and takes `{identity_id, machine_key, timestamp, nonce, signature}`; it returns `{identity_id, machine_id}`. New identity-core errors map to 400 (stale or bad signature) and 409 (replay).
- `/v1/machines/enroll` is unchanged: a session plus the identity signature over the new machine's key.
- `start_embedded` is split so that tests can serve on a listener they bound themselves (port 0).

## CLI (zid-client)

- `recover --identity-id <uuid> -S ...`: rebuilds the Neural Key, creates a fresh device root and machine key, signs and posts with no session, then stores the new 2+3 split and the device root. The "create a new identity" branch is removed.
- New `request-enrollment --identity-id <uuid>` (run on the new machine): asks for a new passphrase, creates the device root and machine key, saves the credentials (no shards) and writes the request token to a file.
- `enroll-machine --request <file|token>` (run on an existing, logged-in machine): shows the device and fingerprint, rebuilds the identity key (passphrase plus 1 shard, or 3 shards on a device without stored shards), signs and enrolls.
- Credentials keep the shards as `Option` (enrolled machines have none); `identity_signing_public_key` becomes optional.
- The flow logic is split from the prompts and takes a session directory, so tests can run it against an in-process server.

## Desktop (zid-bin)

- Recovery asks for the identity ID together with the shards, then posts the signed request without a session. The warning copy is corrected.
- New onboarding path "Add this device to an identity": enter the identity ID, device name and passphrase; the credentials are saved and the request token is shown with a copy button and its fingerprint; then go to Login.
- The Machines → Enroll dialog takes the pasted request token (it shows the device name and fingerprint), the passphrase and 1 shard (or 3 shards when this device stores none).
- `StoredCredentials` holds the shards as `Option`. New UI goes in new modules so render.rs, setup.rs and state.rs don't grow.

## Tests

- zid-crypto: recovery message layout and the enrollment token round trip, including rejection of bad tokens.
- identity-core: a recovery keeps the ID and revokes the old machines; bad signature, wrong purpose, stale timestamp and replay are each rejected.
- `tests/integration/recovery_enrollment.rs` runs an in-process server over HTTP: recovery with no Authorization header keeps the identity ID, the new machine logs in, the old one is revoked, and a bad or replayed signature is rejected. Enrollment is followed by a login whose machine key is rebuilt from a passphrase-encrypted device root.
- zid-bin and zid-client get flow tests that run their real recovery and enroll-then-login code against an in-process server.

## Decisions beyond the brief

- Recovery revokes all other machines of the identity, since the lost device may be compromised.
- Recovery is refused for frozen, disabled and managed identities.
- The user supplies the identity ID at recovery, because it can't be derived from the Neural Key.
- Enrolled machines store no shards; identity-key actions on them need 3 shards.
- The enrollment request travels as a copy/paste or file token, with a fingerprint the user compares on both machines.
- The timestamp window is ±300 s.
