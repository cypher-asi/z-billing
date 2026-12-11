---
name: zpay sign in redirect flow
overview: 'Build zpay''s half of the cross-site sign-in COO9 chose: the operator is redirected to zauth with an authorization code request (PKCE S256), zauth returns them only to the exact URL `https://zpay.zero.tech/operator/api/sign-in/callback`, and zpay''s server exchanges the code for a short-lived `z-billing` token and sets the existing console cookie. The flow stays off by default, and the current sign-in screen (with the same-site `zid.session` fallback) is unchanged until zauth and zpay''s settings support it.'
created_at: 2026-12-11T21:58:35Z
updated_at: 2026-12-11T22:00:10Z
author: 5faa1642b93b6ebd30575550c03057b43c9ee967a21a1f197b9d19b7c2548365
machine: local
todos:
- id: start-redirect
  content: git_start_task from aura/zpay-sign-in-like-zauth-5faa1642
  status: completed
- id: server-flow
  content: 'Server: sign-in options, /start, /callback with PKCE S256, state cookie, code exchange, verify + grant, config, coverage, integration tests'
  status: completed
  assignee: rust-engineer
  phase: Build
- id: console-flow
  content: 'Console: getSignInOptions, redirect flag, sign_in notices and URL cleanup, Continue with zero sign in link, tests'
  status: completed
  phase: Build
- id: docs-flow
  content: 'Docs: both decisions, the frozen contract and the zauth change in operator-sign-in.md; settings and routes elsewhere'
  status: completed
  phase: Build
- id: verify-flow
  content: Verify Rust fmt/clippy/tests, console build/tests, coverage, packaging, and a browser run against a stub zauth
  status: in_progress
- id: ship-flow
  content: git_ship, tell COO9 of any contract change, report
  status: pending
---

# zpay sign in redirect flow

Build zpay's half of the cross-site sign-in COO9 chose: the operator is redirected to zauth with an authorization code request (PKCE S256), zauth returns them only to the exact URL `https://zpay.zero.tech/operator/api/sign-in/callback`, and zpay's server exchanges the code for a short-lived `z-billing` token and sets the existing console cookie. The flow stays off by default, and the current sign-in screen (with the same-site `zid.session` fallback) is unchanged until zauth and zpay's settings support it.

## Todos

- [x] git_start_task from aura/zpay-sign-in-like-zauth-5faa1642
- [x] Server: sign-in options, /start, /callback with PKCE S256, state cookie, code exchange, verify + grant, config, coverage, integration tests (@rust-engineer)
- [x] Console: getSignInOptions, redirect flag, sign_in notices and URL cleanup, Continue with zero sign in link, tests
- [x] Docs: both decisions, the frozen contract and the zauth change in operator-sign-in.md; settings and routes elsewhere
- [~] Verify Rust fmt/clippy/tests, console build/tests, coverage, packaging, and a browser run against a stub zauth
- [ ] git_ship, tell COO9 of any contract change, report

<!-- end of generated header: edit below -->

## Context

COO9 approved this plan as written, with both decisions: build on `aura/zpay-sign-in-like-zauth-5faa1642` (the zauth look and the `zid.session` read, still in the merge queue), and keep the same-site storage read as a fallback. ENG184 is building the zauth side on cypher-asi/zauth against the contract below. **The contract is frozen:** if any path, parameter name, client id, error code or token lifetime has to change during the build, report it to COO9 with `send_to_agent` before shipping so it can be passed to ENG184.

zauth at `3330f42` has no authorization server yet. It uses PKCE only as a client of Google and other providers, and issues one audience per server. So zpay builds against the fixed contract, and the zauth half goes into the doc.

## Decisions (recorded in `docs/operator-sign-in.md`)

- **Start from the earlier branch.** This work builds on `aura/zpay-sign-in-like-zauth-5faa1642`. If that branch lands first, the overlap merges cleanly.
- **Same-site storage stays as a fallback.** Reading zauth's `zid.session` from zpay.zero.tech's own localStorage stays. The redirect flow is the cross-site mechanism. The order on load is: cookie session, then `zid.session`, then the sign-in screen (with the redirect button when the flow is on).
- **Backend for frontend.** zpay's server holds `state` and the PKCE verifier in a short-lived HttpOnly cookie, takes the callback and exchanges the code server to server. The code, verifier and token never reach JavaScript, and zauth needs no CORS.
- **No shared `.zero.tech` cookie and no CORS change**, as COO9 directed.
- **State cookie** `__Host-zpay-sign-in` (`Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=600`). The `__Host-` prefix stops another `*.zero.tech` site from planting one. `Lax` is needed for zauth's cross-site top-level redirect back. Every callback clears it, so it is single use.
- **Public client** with PKCE S256 and no client secret.
- **Off by default.** It turns on only when `ZERO_SIGN_IN_AUTHORIZE_URL`, `ZERO_SIGN_IN_CLIENT_ID` and `ZERO_SIGN_IN_REDIRECT_URI` are all set and valid.

## Contract (frozen; shared with ENG184)

**zpay server routes** (all `Cache-Control: no-store`):

- `GET /operator/api/sign-in` needs no session and answers `200 {"redirect": true|false}`.
- `GET /operator/api/sign-in/start`:
  - Enabled: makes `state` (32 random bytes, base64url) and a verifier (32 random bytes, base64url, 43 characters), sets the state cookie, and answers `303` to `AUTHORIZE_URL?response_type=code&client_id=…&redirect_uri=…&code_challenge=<S256>&code_challenge_method=S256&state=…`.
  - Disabled: `303 /operator?sign_in=unavailable`.
- `GET /operator/api/sign-in/callback?code=…&state=…` (or `?error=…&state=…`):
  1. Read the state cookie and always clear it; compare `state` in constant time.
  2. `POST ZERO_SIGN_IN_TOKEN_URL` (default `AUTH_BASE_URL/v1/oauth/token`), form-encoded: `grant_type=authorization_code`, `code`, `redirect_uri`, `client_id`, `code_verifier`. 10 second timeout, 64 KiB response limit.
  3. Take `access_token` from the JSON answer, verify it with `ZeroSignIn::verify` and the operator grant, exactly like the `Operator` extractor.
  4. Success: set `access_token` with the same cookie as `POST /operator/api/session`, `303 /operator`.
  5. Otherwise `303 /operator?sign_in=<reason>`:

| Reason | When |
|---|---|
| `cancelled` | zauth returned `error=access_denied` |
| `invalid_request` | Cookie missing or expired, state mismatch, code missing, or any other zauth `error` |
| `not_signed_in` | Token endpoint answered 400 or 401, or the token failed verification |
| `not_an_operator` | Identity has no operator grant |
| `unavailable` | Flow disabled, zauth unreachable or 5xx, or an unreadable answer |

Failures log the reason only, never the code, verifier or token.

**What zauth must add** (ENG184):
1. Client `zpay-operator`: public, PKCE S256 required, exactly one redirect URI `https://zpay.zero.tech/operator/api/sign-in/callback`, audience `z-billing`.
2. `GET https://zauth.zero.tech/oauth/authorize`: an unknown client or inexact redirect URI shows an error page and never redirects; the user signs in or reuses their zauth session; then redirect with `code` and `state`, or `error=access_denied&state=…` on cancel.
3. `POST /v1/oauth/token`, server to server, no CORS: the code is single use, about 60 seconds, bound to client, redirect URI and challenge; `S256(code_verifier)` must match; it issues `{access_token, token_type: "Bearer", expires_in}` with `aud: ["z-billing"]`, at most 900 seconds, on a real session so introspection works. Errors follow RFC 6749 (`invalid_grant`, `invalid_client`, `invalid_request`).
4. zpay settings: `ZERO_SIGN_IN_AUTHORIZE_URL`, `ZERO_SIGN_IN_CLIENT_ID`, `ZERO_SIGN_IN_REDIRECT_URI`, optional `ZERO_SIGN_IN_TOKEN_URL`.

## Console

- `api.getSignInOptions()`: one GET of `/operator/api/sign-in`; `{redirect: true}` only for exactly that body, otherwise `{redirect: false}`; never retried.
- `startConsole` asks for the options only when the console ends up locked, and adds `redirect` to the locked phase.
- `signInResultNotice(search)` maps the `sign_in` query parameter to a notice (unknown values: none). `boot` reads `location.search` and strips the parameter with `history.replaceState`; the notice shows when the console ends up locked without its own notice.
- With `redirect` true the sign-in screen shows a block primary link "Continue with zero sign in" (`href="/operator/api/sign-in/start"`) and the token form under an "Or use an access token" divider, like zauth's OAuth section. With it false the screen is unchanged.

## Work

- **Server** (rust-engineer subagent, `crates/z-billing-service/**`, `operator-app/check-coverage.py`, `operator-app/workflows.json`): new `src/handlers/operator_sign_in.rs` (a module directory if over 500 lines), config fields with validation (`https` only, `http` only for localhost/127.0.0.1, no query or fragment on the authorize URL), routes mounted in `routes.rs`, the module added to `check-coverage.py`'s scanned list and the three routes to the `operator-session` workflow. Integration tests (wiremock, `support/zauth.rs`) that COO9 requires: **start** (disabled and enabled: 303, PKCE parameters, cookie flags), **callback with good state** (cookie set, 303 `/operator`), **bad state and missing cookie**, **failed exchange** (400/401 and 5xx/unreachable), **rejected token** (bad signature or wrong audience), **non-operator**, plus `access_denied`. Each refusal sets no `access_token` and clears the state cookie.
- **Console** (me): `api.js`, `app.js`, the divider in `style.css`, and `signin.test.mjs` cases for options, notices and the button.
- **Docs** (me): `docs/operator-sign-in.md` gets a "Cross-site sign-in: the redirect flow" section with both decisions, the contract table, the zauth change and the settings; `docs/operator-identity.md` and `docs/operator-console-live.md` get the settings and routes.
- **Verify:** `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p z-billing-service`; the console build and node tests, `check-coverage.py`, the packaging check; and a browser run in headless Chromium against a stub zauth (a loopback authorize page that redirects back and a token endpoint) with the real billing service, ending in the console, plus a cancel run.
- **Ship** with `git_ship`. The queue runner is down per COO9, so a waiting entry is expected.
