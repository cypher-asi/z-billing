## What this adds

Service tokens. A service identity registered in `SERVICE_CLIENTS` signs in with its zid machine key and gets refreshable, revocable tokens whose only audience is another service's. The first service is **aura-gateway**: it gets `z-billing` tokens, and zpay accepts them through zauth's JWKS and `/v1/auth/introspect`. The two services share no secret.

This branch is built on the unmerged OAuth authorization code + PKCE change (`853ce18`, "Sign in to zpay's operator console with zauth"). It reuses that change's client audiences, `issue_client_token` and `introspect_token_any_audience`. Merge that PR first, or open this one with both commits.

- **`SERVICE_CLIENTS`** is a JSON array of `{client_id, identity_id, audience[, disabled]}`. It defaults to empty, so existing deployments are unchanged. An invalid entry stops startup: a bad or duplicate client id or identity, an empty or spaced audience, an audience equal to `JWT_AUDIENCE`, or an unknown field.
- **`POST /v1/auth/login/machine`** takes an optional `"audience"`:
  - A registered service gets an access token with `aud: [audience]`, `capabilities: []`, a lifetime of `min(ACCESS_TOKEN_EXPIRY_SECONDS, 900)`, and every usual claim, on a real session. It also gets a refresh token.
  - Without `audience`, or with `JWT_AUDIENCE`, sign-in works exactly as before.
  - Anyone not registered for the audience gets 403.
- **`POST /v1/auth/refresh`** keeps the audience on a service session. Rotation and reuse detection are unchanged. Refresh answers 403 once the entry is disabled or removed.
- **`POST /v1/auth/introspect`**:
  - It accepts service tokens as bearer and in the body, and answers `{active, identity_id, …}`.
  - It is the only route that accepts them. Every other route still verifies `JWT_AUDIENCE` alone.
  - Registered services are not counted against the per-identity limit (1000 per hour) here.
- **A registered service never gets a person session.** Email, OAuth, wallet and machine sign-in without its audience all answer 403. A session it opened before it was registered is never active.
- **`"disabled": true`** cuts a service off and keeps it marked as a service:
  - Its tokens go inactive at the next introspection.
  - Refresh and sign-in are refused.
  - It still gets no person session.
- **zid-sessions**:
  - `ServiceClientGrant`, `with_service_clients`, `create_service_session`
  - a new column family, `service_sessions` (session id → identity, audience, expiry), swept by the cleanup cron (`service_sessions_removed`)
  - errors `NotServiceClient` and `ServiceIdentity` (both 403)
- **zid-client**:
  - `create-service-identity --name aura-gateway --out <file>` creates a self-sovereign identity with one machine key. The identity's Neural Key is used once and dropped. The command writes a 0600 env file with `ZAUTH_IDENTITY_ID`, `ZAUTH_MACHINE_ID` and `ZAUTH_MACHINE_KEY` (a 32-byte seed as hex; secret), and prints the `SERVICE_CLIENTS` entry.
  - `service-token --audience z-billing` signs in with those settings and prints the access token, never the refresh token.
- **Docs**: `docs/integration/service-clients.md`, a README row for `SERVICE_CLIENTS`, and the `audience` field and refresh note in `docs/api/v1-reference.md`.
- `crates/zid-server/src/api/mod.rs`: `cargo fmt` reorders one `pub mod` line from the PKCE commit.

## Why machine-key sign-in and not `client_credentials`

zauth machine keys are zid ML-DSA-87 keys, and JOSE has no algorithm for them. An RFC 7523 `private_key_jwt` client assertion would therefore need a format of our own, so OAuth tooling would not interoperate with it anyway. The existing challenge flow already provides:

- single-use, server-chosen nonces across instances
- a client implementation (`zid-client`)
- a real session with refresh rotation, reuse detection and every existing revocation lever

The change is one optional request field and no new grant endpoint.

## Security choices

- **Registration is deployment config only**, as with `OAUTH_CLIENTS`. Nothing in a request can make an identity a service.
- **Audience separation.** A service token never carries `JWT_AUDIENCE`, and a service gets no zauth (zero-vault) token. zpay refuses `zero-vault`, and zauth refuses `z-billing` everywhere except introspection.
- **Real revocation.** The token carries its session's `session_id`. Revoking the session or the machine key, freezing the identity, or disabling the entry makes it inactive.
- **`Session` is not changed.** It is stored as bincode, so a new field would break existing rows. The marker lives in its own column family. A session whose marker fails to write is never active.
- **The credential is only the machine key seed**, held by the service. Capabilities do not change zid's derived key bytes; a test covers this, so aura-gateway can derive with `SIGN` only.
- **The introspection limit exemption** covers registered services on `/v1/auth/introspect` only. The per-IP limit still applies.

## Deployment

- **zauth**: nothing changes until `SERVICE_CLIENTS` is set. No database migration is needed: rows live in the existing `zid_kv` table. Then:
  1. On a trusted machine, run `cargo run -p zid-client -- --server https://zauth.zero.tech create-service-identity --name aura-gateway --audience z-billing --out aura-gateway.credential`. It prints the `identity_id`.
  2. Set `SERVICE_CLIENTS='[{"client_id":"aura-gateway","identity_id":"<identity_id>","audience":"z-billing"}]'` and redeploy.
  3. Give aura-gateway `ZAUTH_URL=https://zauth.zero.tech` and the three settings from the file, with `ZAUTH_MACHINE_KEY` as a secret. Then delete the file.
  4. In zpay, set `AURA_GATEWAY.identity_id` to the `identity_id` (`crates/z-billing-service/src/settings.rs`).
  5. To check, run `zid-client --server https://zauth.zero.tech service-token --audience z-billing`.
- Keep `JWT_ISSUER` equal to zpay's `AUTH_ISSUER`. zauth's default is `https://zid.zero.tech`, and zpay's default is its `AUTH_BASE_URL`, `https://zauth.zero.tech`.

## Tests

- `crates/zid-sessions/src/tests/service_sessions.rs` (14 tests):
  - claims zpay checks, and the 900 s cap
  - only registered identity and audience pairs, and the machine must be the service's own
  - no default-audience session for a service
  - a grant for the default audience is dropped
  - refresh keeps the audience, rotates, and detects reuse
  - introspection: accepted for any audience, refused by the default check
  - session and machine revocation
  - removal and disable cut the service off
  - pre-registration sessions are never active
  - people's tokens and OAuth client tokens are unchanged
  - the sweep
- `crates/zid-server/src/service_clients.rs`: the registry is parsed, invalid entries stop startup, and the disabled flag is read.
- `crates/zid-client/src/commands/service.rs`: credential round trip and refusals, capability-independent key, a new 0600 file that is never overwritten, and the whole create-then-sign-in flow against an in-process server.
- `tests/integration/service_tokens.rs` (real server on Postgres):
  - aura-gateway signs in, refreshes and replays, with zpay's exact check (JWKS signature, issuer, audience, at most 900 s, every claim, then introspection)
  - service and person sign-ins stay apart
  - disabling or removing the entry
  - 1010 introspections pass the per-identity limit
- `tests/integration/stored_types/service_session_records.rs`: the new record round-trips sealed.
- Checked by hand against the real `zid-server` and `zid-client` binaries on Postgres: create the identity, see sign-in refused before registration, set `SERVICE_CLIENTS`, then `service-token`. The token had `aud ["z-billing"]` and a lifetime of 900, and introspection answered `active: true` for the identity.

Run locally before opening:
- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `ZID_TEST_DATABASE_URL=… cargo test --locked --workspace`

All pass.
