---
name: 'zauth: z-billing service tokens for aura-gateway'
overview: Let a registered service identity (aura-gateway) sign in to zauth with its machine key and get revocable, refreshable `z-billing` tokens that zpay's existing verification and introspection accept, built on top of ENG184's unmerged OAuth/PKCE zauth change and handed off as a fetchable branch in cypher-asi/zpay.
created_at: 2026-12-12T09:58:28Z
author: 07b673232896e768056c7d72afb2c04964e9de06f4cc4505715642a8d29da1b1
model: claude/claude-opus-5-5
machine: aura-eng202-07b6
todos:
- id: sessions
  content: 'zid-sessions: service grants, create_service_session, refresh/introspection rules, CF + record, cleanup, errors, unit tests'
  status: pending
- id: server
  content: 'zid-server: SERVICE_CLIENTS registry + tests, config/state wiring, login_machine audience, person sign-in refusal, introspection limit exemption, error mapping'
  status: pending
- id: client
  content: 'zid-client: create-service-identity and service-token subcommands'
  status: pending
- id: itests
  content: Integration test over HTTP (Postgres) + stored_types round trip
  status: pending
- id: docs
  content: 'zauth docs: service-clients.md, README row, API reference'
  status: pending
- id: verify
  content: Run zauth fmt, clippy -D warnings, workspace tests with Postgres
  status: pending
- id: handoff
  content: Commit zauth change + PR.md, push to cypher-asi/zpay branch outside merge queue
  status: pending
- id: zpay-docs
  content: Correct zpay docs/configuration.md aura-gateway section and ship via merge queue
  status: pending
---

# zauth: z-billing service tokens for aura-gateway

Let a registered service identity (aura-gateway) sign in to zauth with its machine key and get revocable, refreshable `z-billing` tokens that zpay's existing verification and introspection accept, built on top of ENG184's unmerged OAuth/PKCE zauth change and handed off as a fetchable branch in cypher-asi/zpay.

## Todos

- [ ] zid-sessions: service grants, create_service_session, refresh/introspection rules, CF + record, cleanup, errors, unit tests
- [ ] zid-server: SERVICE_CLIENTS registry + tests, config/state wiring, login_machine audience, person sign-in refusal, introspection limit exemption, error mapping
- [ ] zid-client: create-service-identity and service-token subcommands
- [ ] Integration test over HTTP (Postgres) + stored_types round trip
- [ ] zauth docs: service-clients.md, README row, API reference
- [ ] Run zauth fmt, clippy -D warnings, workspace tests with Postgres
- [ ] Commit zauth change + PR.md, push to cypher-asi/zpay branch outside merge queue
- [ ] Correct zpay docs/configuration.md aura-gateway section and ship via merge queue

<!-- end of generated header: edit below -->

## Context

zpay accepts only zauth tokens with audience `z-billing` whose `sub` is `AURA_GATEWAY.identity_id`, verified offline (EdDSA, issuer, audience, lifetime at most 900 s, every zauth claim) and then through `POST /v1/auth/introspect`. zauth today gives every token the single `JWT_AUDIENCE` (`zero-vault`). ENG184's change (`FETCH_HEAD~1` of `aura/zauth-oauth-pkce-handoff-eng184`, on top of zauth main `07a7dc6`) already adds client audiences, `issue_client_token` and `introspect_token_any_audience`, so this work builds on it.

Finding that shapes the design: zauth machine keys are zid ML-DSA-87 (+ ML-KEM-1024) keys, not Ed25519. JOSE has no algorithm for them, so an RFC 7523 `private_key_jwt` client assertion cannot be signed with the machine key without inventing an assertion format.

## Decisions

- **Machine-key sign-in with an `audience` field, plus refresh, instead of a `client_credentials` grant.** `POST /v1/auth/login/machine` takes an optional `"audience": "z-billing"`. The zid challenge flow already gives single-use, server-chosen nonces across instances, already has client code (`zid-client`), and creates a real session that every existing lever revokes. `/v1/auth/refresh` keeps the session's audience, with zauth's rotation and reuse detection. `client_credentials` with `private_key_jwt` would need a non-standard assertion for ML-DSA keys, so it brings no interoperability benefit here.
- **Service clients are deployment config: `SERVICE_CLIENTS`.** It is a JSON array of `{client_id, identity_id, audience}`, empty by default, so existing deployments are unchanged. Invalid entries stop startup: a bad id, a duplicate client or identity, unknown fields, or an audience equal to `JWT_AUDIENCE`. This matches `OAUTH_CLIENTS` and zpay's "allowed identities are reviewed config" rule.
- **A registered service identity never gets a person token.** Every person sign-in path (`create_login_session`: machine without audience, email, OAuth, wallet) refuses it with 403. Its tokens carry no capabilities or scope and are refused by every route except `/v1/auth/introspect`.
- **Service sessions are marked in a new column family, `service_sessions`.** The record is `session_id → {identity_id, audience, created_at, expires_at}`. `Session` itself is not changed, because it is stored as bincode and old rows must keep decoding. Refresh and introspection require the record's (identity, audience) pair to still be registered. Removing the `SERVICE_CLIENTS` entry is therefore a kill switch: tokens go inactive at zpay's next check, and refresh is refused.
- **Token shape matches zpay exactly.** It is signed with the same `SessionService` key ring and issuer as every other token, with `aud: ["z-billing"]`, lifetime `min(ACCESS_TOKEN_EXPIRY_SECONDS, 900)`, and zauth's full claim set.
- **Introspection is exempt from the per-identity request limit for registered service identities.** The limit is 1000 requests per hour by default. zpay introspects on every aura-gateway request, so without the exemption billing would fail with 503 after 1000 calls an hour.
- **The operator CLI lives in `zid-client`.** `create-service-identity` creates the identity with one `AUTHENTICATE`-only machine key and writes a single 0600 credential file for aura-gateway. The identity Neural Key is used once and discarded; rotation means creating a new service identity and switching config. `service-token` signs in with the credential and prints the token response, which serves both as an operator check and as a reference client.

## zauth changes (in the `/tmp/w/zauth` worktree, on top of 853ce18)

- `zid-sessions`: `ServiceClientGrant`, `with_service_clients`, `create_service_session`, refresh dispatch, introspection checks, `CF_SERVICE_SESSIONS` with its record, a cleanup sweep, and new errors.
- `zid-server`: the `service_clients.rs` registry with tests, the `Config` field, state wiring, the `audience` field on machine login, the person sign-in refusal, the introspection limit exemption, and error mapping.
- `zid-client`: the two subcommands.
- Docs: `docs/integration/service-clients.md`, the README env row and the API reference.
- Tests:
  - session unit tests: claims, refresh, introspection, revocation, deregistration, and old audiences unchanged
  - registry tests
  - an HTTP integration test on Postgres that runs exactly the aura-gateway and zpay calls
  - a `stored_types` round trip for the new record
- Run zauth's `cargo fmt --check`, `cargo clippy --locked --workspace --all-targets -D warnings` and `cargo test --locked --workspace` with Postgres.

## Hand-off and zpay

- Push the zauth commit, plus a `PR.md` commit on top, to a new `aura/zauth-service-tokens-handoff-eng202` branch in cypher-asi/zpay. Push it outside the merge queue (`git_push` with `enqueue: false`); it never goes to zpay main.
- Correct zpay's `docs/configuration.md` through the merge queue: the machine key is ML-DSA-87, not Ed25519; describe the real request flow (`audience` field, refresh); describe operator setup (`SERVICE_CLIENTS`, CLI).
- zpay's verification code needs no change: the token shape and introspection answer match what it checks.
