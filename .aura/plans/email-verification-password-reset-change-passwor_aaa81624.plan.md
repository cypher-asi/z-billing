---
name: Email verification, password reset, change-password and atomic sign-up
overview: 'Close REV91''s High 6 and the sign-up takeover finding: verification and reset emails through a pluggable sender (Resend default), OPAQUE-based reset and change-password, and every managed sign-up and email attach committed as one insert-if-absent transaction.'
created_at: 2026-12-09T02:22:57Z
author: 64f2d366d0a1b71b8c01802580226eda71490cb85a57c7a015521cdd1ca7cb74
model: claude/claude-opus-5-5
machine: aura-rus737-64f2
todos:
- id: storage-insert
  content: Batch insert-if-absent in zid-storage (memory, Postgres, RocksDB, mock) with conformance tests
  status: pending
- id: stage-identity
  content: stage_managed_identity with random ids in zid-identity-core; one-batch email/OAuth/wallet sign-up in zid-methods
  status: pending
- id: tokens
  content: Email token store (hashed, expiry, single-use, cooldown, cleanup) and new column families
  status: pending
- id: flows
  content: Verification, pending attach, password reset, change-password and the unverified-account gate in zid-methods
  status: pending
- id: sender
  content: EmailSender trait, Resend provider, log/capture senders, config env vars and readiness report in zid-server
  status: pending
- id: routes
  content: HTTP routes, error mapping and gating in zid-server
  status: pending
- id: tests
  content: Integration tests over HTTP on Postgres for every flow, race test for sign-up, fmt/clippy/tests, ship
  status: pending
---

# Email verification, password reset, change-password and atomic sign-up

Close REV91's High 6 and the sign-up takeover finding: verification and reset emails through a pluggable sender (Resend default), OPAQUE-based reset and change-password, and every managed sign-up and email attach committed as one insert-if-absent transaction.

## Todos

- [ ] Batch insert-if-absent in zid-storage (memory, Postgres, RocksDB, mock) with conformance tests
- [ ] stage_managed_identity with random ids in zid-identity-core; one-batch email/OAuth/wallet sign-up in zid-methods
- [ ] Email token store (hashed, expiry, single-use, cooldown, cleanup) and new column families
- [ ] Verification, pending attach, password reset, change-password and the unverified-account gate in zid-methods
- [ ] EmailSender trait, Resend provider, log/capture senders, config env vars and readiness report in zid-server
- [ ] HTTP routes, error mapping and gating in zid-server
- [ ] Integration tests over HTTP on Postgres for every flow, race test for sign-up, fmt/clippy/tests, ship

<!-- end of generated header: edit below -->

## Storage: insert-if-absent inside a batch

`Batch` gains `insert_raw` (and `BatchExt::insert`). A batch with inserts commits only if none of the inserted keys exist; otherwise nothing is applied and commit returns `StorageError::AlreadyExists`. Memory checks under its lock, Postgres runs `INSERT .. ON CONFLICT DO NOTHING` inside the batch transaction and rolls back on a miss, RocksDB checks and writes under the storage's insert lock. Conformance tests run on all three.

## Atomic sign-up and no derived ids

`IdentityCore::create_managed_identity` becomes `stage_managed_identity(params, &mut dyn Batch)`: a random identity id (no longer derived from the email or provider id, so an existing identity is never returned), the identity record staged as an insert. Email, OAuth and wallet sign-up stage the identity, an insert of the method claim (`auth_links_by_method`), an insert of the credential key and the link records into one batch and commit once. A concurrent or later registrant gets a conflict and writes nothing.

Every email path claims the same two keys (`auth_credentials[email]`, `auth_links_by_method["email:.."]`), so settings-added emails and sign-ups exclude each other.

## Tokens

32 random bytes, base64url, sent only by email. Stored under their BLAKE3 hash with purpose, email, identity and expiry (verification 24 h, reset 30 min). One live token per purpose and address (a new one replaces the old), single use via an atomic consumed marker, and a 60 s per-address resend cooldown. Expired tokens are removed by the cleanup task.

## Flows

- Sign-up finish sends a verification email; the response gains `email_verified: false`.
- Adding an email from settings no longer writes the credential: it stores a pending attachment with the OPAQUE record and emails a token. Verifying it claims the address atomically (409 if someone else claimed it meanwhile).
- Password reset: request (always 202), then init/finish with the token as OPAQUE re-registration. Finish replaces the password file, marks the email verified and revokes all sessions.
- Change password: one OPAQUE login with the current password and one registration with the new one in the same two round trips; finish checks the old password, swaps the record and revokes the identity's other sessions.

## Email sender

`zid-server::email` has an `EmailSender` trait, a Resend provider (reqwest, rustls, 10 s timeout) and a log sender plus a capture sender for tests. Emails are sent in the background so response time does not depend on whether an address exists. Without `RESEND_API_KEY` the server starts, logs an error at startup and on each skipped email, and `/ready` reports `email: "not_configured"`.

## Decisions

- Unverified sign-ups may log in and use the account, but may not add credentials (email, wallet, OAuth), enroll machines or upgrade to self-sovereign until verified (403 `EMAIL_NOT_VERIFIED`), so an address squatter cannot plant a second way in before the real owner reclaims it with a password reset.
- Settings-added emails are not usable and do not hold the address until verified.
- Sign-up of a taken address answers 409 (sign-up auto-logs in, so it cannot look identical); login init, reset request and resend are enumeration-safe.
- Provider: Resend by default (`EMAIL_PROVIDER=resend|log`). Env: `RESEND_API_KEY`, `EMAIL_FROM`, `APP_BASE_URL` (links to `/verify-email?token=` and `/reset-password?token=`).
- The embedded desktop server uses the log sender.
