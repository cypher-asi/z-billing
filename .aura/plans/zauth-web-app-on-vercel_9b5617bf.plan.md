---
name: zauth web app on Vercel
overview: A consumer web app for ZID accounts served by zid-server itself at https://zauth.zero.tech, with self-custody keys generated and kept in the browser via a WASM build of zid-crypto, plus every managed-account flow the API implements, and a separate diagnostics page.
created_at: 2026-12-09T01:52:03Z
author: 7f1c76d0e0f5732a4ccd1108d9f1cd588f5c3b6f2ce3ef0893262435fcf0e957
model: claude/claude-opus-5-5
machine: aura-fen14-7f1c
todos:
- id: wasm
  content: 'crates/zid-web: wasm-bindgen wrappers for identity creation, vault, challenge signing, enrollment, recovery, OPAQUE; native unit tests'
  status: pending
- id: server
  content: 'zid-server: serve WEB_APP_DIR as fallback with SPA navigation rule, security and cache headers; tests'
  status: pending
- id: web
  content: 'web/: React + Vite + TS app with sign up, sign in, account, devices, linked accounts, namespaces, OAuth callback, diagnostics page'
  status: pending
- id: build
  content: Build scripts, Dockerfile.vercel stages, .dockerignore/.vercelignore/.gitignore
  status: pending
- id: verify
  content: Local end-to-end run of every flow against zid-server, fmt/clippy/tests, docker build, vercel-check
  status: pending
- id: ship
  content: Changelog note if needed, git_ship, report to COO11
  status: pending
---

# zauth web app on Vercel

A consumer web app for ZID accounts served by zid-server itself at https://zauth.zero.tech, with self-custody keys generated and kept in the browser via a WASM build of zid-crypto, plus every managed-account flow the API implements, and a separate diagnostics page.

## Todos

- [ ] crates/zid-web: wasm-bindgen wrappers for identity creation, vault, challenge signing, enrollment, recovery, OPAQUE; native unit tests
- [ ] zid-server: serve WEB_APP_DIR as fallback with SPA navigation rule, security and cache headers; tests
- [ ] web/: React + Vite + TS app with sign up, sign in, account, devices, linked accounts, namespaces, OAuth callback, diagnostics page
- [ ] Build scripts, Dockerfile.vercel stages, .dockerignore/.vercelignore/.gitignore
- [ ] Local end-to-end run of every flow against zid-server, fmt/clippy/tests, docker build, vercel-check
- [ ] Changelog note if needed, git_ship, report to COO11

<!-- end of generated header: edit below -->

## Deployment layout (decision)

The Vercel project runs one container service (zid-server) with a catch-all rewrite and a cron. The app ships inside that same image and zid-server serves it:

- `Dockerfile.vercel` gains two build stages: one compiles `crates/zid-web` to `wasm32-unknown-unknown` and runs a pinned, checksum-verified `wasm-bindgen` 0.2.108; one runs `npm ci && npm run build` in `web/`. The final image copies `web/dist` to `/app/web` and sets `WEB_APP_DIR=/app/web`.
- zid-server attaches the app as the router fallback, so every API route, `/cron/cleanup` and `/.well-known/jwks.json` keep priority. Static files come from `WEB_APP_DIR`; browser navigations (GET, `Accept: text/html`, no file extension, not under `/v1/`, `/.well-known/`, `/cron/`) get `index.html`; everything else still 404s. Strict CSP (`script-src 'self' 'wasm-unsafe-eval'`, `connect-src 'self'`, `frame-ancestors 'none'`), long cache for hashed `/assets/*`.
- Why: same origin (no CORS), no `vercel.json` or dashboard change, the cron and API are untouched, Vercel's build image has no Rust for the WASM step, and the same binary serves the app locally (`WEB_APP_DIR=web/dist`).

## Crypto boundary

`crates/zid-web` (wasm-bindgen) wraps zid-crypto so the browser uses the exact Rust code: self-custody identity creation (Neural Key, identity key, device root, machine key, creation signature, 3-of-5 Shamir split), an encrypted device vault (Argon2id 64 MiB + XChaCha20-Poly1305, like zid-client), challenge signing, enrollment request/authorization, recovery from shards, and OPAQUE client registration/login. Secrets stay inside WASM objects; only the 3 user shards are shown once for the user to save. Nothing secret goes to the server or to logs.

## User flows (mapped to the server)

- Sign up: self-custody (POST /v1/identity), email + password (OPAQUE /v1/identity/email/register/*), Google/X/Epic (/v1/identity/oauth/*), Ethereum-family wallet (/v1/identity/wallet/*).
- Sign in: this device (challenge + /v1/auth/login/machine), email (OPAQUE /v1/auth/login/email/*), OAuth (/v1/auth/oauth/*), EVM wallet (/v1/auth/login/wallet).
- Session: stored locally, auto refresh (/v1/auth/refresh), sign out (/v1/session/revoke), sign out everywhere (/v1/session/revoke-all).
- Account: identity and tier, linked accounts (list, add email, link OAuth, link wallet, unlink), devices (list, revoke, add a device via enrollment token, recover onto this device from shards), namespaces (list, create, rename, deactivate/reactivate, delete, members).
- Diagnostics page `/status`: health, readiness, JWKS, token introspection, decoded claims. Linked from the footer only.

Flows the server cannot serve from a client are left out and reported: managed to self-sovereign upgrade (needs the server-held managed key's signature), freeze/unfreeze and rotation (server stamps approval timestamps itself; freeze always demands approvals), Solana sign-in, email verification or password reset (no mail provider), setting a primary credential (no-op).

## Verification

Run zid-server locally (RocksDB, dev key) with `WEB_APP_DIR`, drive each flow in a headless browser against it, run `cargo fmt/clippy/test`, `npm run typecheck/lint/test/build`, `docker build -f Dockerfile.vercel`, and `scripts/vercel-check.sh`. Only read-only GETs against zauth.zero.tech.
