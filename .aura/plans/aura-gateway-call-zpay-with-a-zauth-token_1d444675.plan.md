---
name: 'aura-gateway: call zpay with a zauth token'
overview: Replace aura-gateway's shared Z_BILLING_API_KEY / x-api-key with its own zauth machine sign-in and a cached z-billing bearer token, with the 401/403/503 rules from docs/configuration.md, handed off as a branch in cypher-asi/zpay because the bot cannot push to cypher-asi/aura-gateway.
created_at: 2026-12-12T09:59:34Z
author: 38c72fc224a0dd49f40a155032343ff99b5ed2c4a45b19aa97b351aceeacf377
model: claude/claude-opus-5-5
machine: aura-eng201-38c7
todos:
- id: zauth-module
  content: 'Add zauth.rs: config, zid challenge signer, token cache with refresh and login'
  status: pending
- id: billing-helper
  content: Route billing calls through bearer helper with 401-retry-once, 403, 503 rules; drop x-api-key
  status: pending
- id: wire-server
  content: Replace z_billing_api_key in AppState, main.rs env parsing, handlers
  status: pending
- id: tests
  content: 'Tests: header, cache/refresh, 401, 403, 503, zauth down, audience, canonical vector'
  status: pending
- id: docs
  content: 'README, docs/api.md, .env.example: new settings, fail-closed note'
  status: pending
- id: verify-handoff
  content: build/clippy/fmt/test, push hand-off branch with PR.md, report
  status: pending
---

# aura-gateway: call zpay with a zauth token

Replace aura-gateway's shared Z_BILLING_API_KEY / x-api-key with its own zauth machine sign-in and a cached z-billing bearer token, with the 401/403/503 rules from docs/configuration.md, handed off as a branch in cypher-asi/zpay because the bot cannot push to cypher-asi/aura-gateway.

## Todos

- [ ] Add zauth.rs: config, zid challenge signer, token cache with refresh and login
- [ ] Route billing calls through bearer helper with 401-retry-once, 403, 503 rules; drop x-api-key
- [ ] Replace z_billing_api_key in AppState, main.rs env parsing, handlers
- [ ] Tests: header, cache/refresh, 401, 403, 503, zauth down, audience, canonical vector
- [ ] README, docs/api.md, .env.example: new settings, fail-closed note
- [ ] build/clippy/fmt/test, push hand-off branch with PR.md, report

<!-- end of generated header: edit below -->

## Findings

- The bot has no push access to `cypher-asi/aura-gateway` (`permissions.push=false`), so the change ships as a hand-off branch in `cypher-asi/zpay`, `aura/aura-gateway-zauth-handoff-eng201`: aura-gateway's `main` (`ebf0f18`) plus the change, plus one `PR.md` commit that must stay out of aura-gateway. The branch is pushed outside the merge queue and never goes to zpay main.
- zauth machine keys are zid 0.9 keys (ML-DSA-87), not Ed25519. They come only from `zid::derive_machine_keypair(NeuralKey, identity_id, machine_id, epoch, caps)`. aura-gateway therefore depends on the public `cypher-asi/zid` crate at zauth's pinned rev `fb62b6e` and signs `canonicalize_challenge` (130 bytes, ported and checked against a vector produced by zauth's own `zid-crypto`) under the context `(Machine, "zauth-machine-challenge")`.
- Today aura-gateway fails **closed** on the pre-check: a failed `POST /v1/usage/check` returns 503 `BILLING_UNAVAILABLE` to the caller. The debit after the request is a background task that only logs a failure. Both stay as they are.
- On aura-gateway's `main`, `cargo fmt --check` and `cargo clippy -D warnings` already fail (pre-existing, in files this change doesn't need). The change adds no new fmt diff or clippy finding.

## Design

- A new module `crates/domain/proxy/src/zauth.rs` holds `ZauthConfig` (URL, paths, audience, machine and identity ids), a `ChallengeSigner` trait with the zid implementation, and `BillingAuth`, which keeps one token in memory behind a mutex (one sign-in at a time). It renews about 60 s before `exp`, tries `POST /v1/auth/refresh` first and falls back to a fresh challenge login. It checks that the token's `aud` contains the configured audience and logs a clear error otherwise.
- `billing.rs` sends every z-billing call through one helper. It sets `Authorization: Bearer`, and on 401 it drops the token, gets a new one and retries once. A 403 gets no retry and an error log naming zpay's `AURA_GATEWAY.identity_id`. A 503 means billing is unavailable. The request bodies stay the same, and `x-api-key` and `x-service-name` are removed.
- `AppState.z_billing_api_key` is replaced by `billing_auth: BillingAuth`. Every handler passes it where it used to pass the key.
- Settings: `ZAUTH_URL`, `ZAUTH_MACHINE_ID`, `ZAUTH_IDENTITY_ID` and `ZAUTH_MACHINE_KEY` (secret, hex) are required. `ZAUTH_MACHINE_KEY_EPOCH`, `ZAUTH_AUDIENCE` (default `z-billing`) and the `ZAUTH_*_PATH` overrides are optional. `Z_BILLING_API_KEY` is removed.

## Tests

The mock zauth and zpay run as axum servers in the proxy crate. They cover:

- The bearer header, with no `x-api-key` and the body unchanged.
- Caching, plus refresh near expiry and its fallback to login.
- A 401 retried once, then success, and a 401 twice that ends as unavailable.
- A 403 that is not retried, and a 503 that is unavailable and keeps the token.
- zauth being unreachable and a token for the wrong audience.
- The canonical-challenge vector and a zid signature that verifies.
