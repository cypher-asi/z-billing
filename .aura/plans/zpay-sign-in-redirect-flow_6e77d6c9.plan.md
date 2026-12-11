---
name: zpay sign in redirect flow
overview: Prepare zpay for the cross-site sign-in COO9 chose. zpay sends the operator to zauth with an authorization code request (PKCE S256). zauth returns them only to one exact allowlisted URL on zpay.zero.tech. zpay's server exchanges the code for a short-lived `z-billing` token and sets the existing console cookie. The flow stays off, and the current sign-in screen unchanged, until zauth and zpay's settings support it.
created_at: 2026-12-11T21:58:35Z
author: 5faa1642b93b6ebd30575550c03057b43c9ee967a21a1f197b9d19b7c2548365
machine: local
todos:
- id: start-redirect
  content: git_start_task from aura/zpay-sign-in-like-zauth-5faa1642
  status: pending
- id: server-flow
  content: 'Server: /operator/api/sign-in, /start, /callback with PKCE S256, __Host- state cookie, server-side code exchange, verify + grant, config, coverage entries, integration tests'
  status: pending
  phase: Build
- id: console-flow
  content: 'Console: getSignInOptions, redirect flag on locked phase, sign_in result notices and URL cleanup, Continue with zero sign in link and divider, signin.test.mjs cases'
  status: pending
  phase: Build
- id: docs-flow
  content: 'Docs: record the redirect decision, the contract and the zauth change in docs/operator-sign-in.md; settings/routes in operator-identity.md and operator-console-live.md'
  status: pending
  phase: Build
- id: verify-flow
  content: Verify Rust fmt/clippy/tests, console build/tests, coverage, packaging, and a browser run against a stub zauth
  status: pending
- id: ship-flow
  content: git_ship and report to COO9
  status: pending
---

# zpay sign in redirect flow

Prepare zpay for the cross-site sign-in COO9 chose. zpay sends the operator to zauth with an authorization code request (PKCE S256). zauth returns them only to one exact allowlisted URL on zpay.zero.tech. zpay's server exchanges the code for a short-lived `z-billing` token and sets the existing console cookie. The flow stays off, and the current sign-in screen unchanged, until zauth and zpay's settings support it.

## Todos

- [ ] git_start_task from aura/zpay-sign-in-like-zauth-5faa1642
- [ ] Server: /operator/api/sign-in, /start, /callback with PKCE S256, __Host- state cookie, server-side code exchange, verify + grant, config, coverage entries, integration tests
- [ ] Console: getSignInOptions, redirect flag on locked phase, sign_in result notices and URL cleanup, Continue with zero sign in link and divider, signin.test.mjs cases
- [ ] Docs: record the redirect decision, the contract and the zauth change in docs/operator-sign-in.md; settings/routes in operator-identity.md and operator-console-live.md
- [ ] Verify Rust fmt/clippy/tests, console build/tests, coverage, packaging, and a browser run against a stub zauth
- [ ] git_ship and report to COO9

<!-- end of generated header: edit below -->

## Context

My earlier branch `aura/zpay-sign-in-like-zauth-5faa1642` (the zauth look and `zid.session` auto sign-in) is in the merge queue but not merged yet. This task starts from that branch, so it carries those commits; if they land first the overlap is a no-op.

zauth at `3330f42` is not an authorization server. It uses PKCE only as a client of Google and other providers. It has no authorize page for other apps, no token endpoint, no client registry, and it issues one audience per server. So zpay builds its half against a fixed contract, and the zauth half goes into the doc as the change zauth must make.

## Decisions

- **Backend for frontend.** zpay's server runs the whole protocol: it makes `state` and the PKCE verifier, holds them in a short-lived HttpOnly cookie, takes the callback and exchanges the code server to server. The code, verifier and token never reach JavaScript, and zauth needs no CORS. This follows the IETF guidance for browser apps.
- **Exact redirect URI:** `https://zpay.zero.tech/operator/api/sign-in/callback`. The existing catch-all route already sends it to the billing function, so `vercel.json` does not change.
- **The state cookie** is `__Host-zpay-sign-in` (`Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=600`), holding state and verifier. The `__Host-` prefix stops another `*.zero.tech` site from planting one, which blocks login CSRF. `Lax` is needed because zauth's redirect back is a cross-site top-level GET. Every callback clears the cookie, so it is single use.
- **No shared cookie and no CORS change**, as COO9 directed. The token is still verified like any zero sign in token: EdDSA, issuer, audience `z-billing`, at most 900 seconds, introspection, then `OPERATOR_IDENTITY_IDS`.
- **Off by default.** The flow turns on only when `ZERO_SIGN_IN_AUTHORIZE_URL`, `ZERO_SIGN_IN_CLIENT_ID` and `ZERO_SIGN_IN_REDIRECT_URI` are all set and valid. Until then the sign-in screen is exactly as now, and the "Continue with zero sign in" button is hidden.
- **Public client** with PKCE S256 and no client secret. A secret can be added later if zauth wants one.
- **`zid.session` stays.** The local storage read from the last task stays as a compatible fallback. The redirect flow is the cross-site mechanism.

## Contract (server)

All answers are `Cache-Control: no-store`.

- `GET /operator/api/sign-in` needs no session. It answers `200 {"redirect": true|false}`.
- `GET /operator/api/sign-in/start`:
  - **Enabled:** it makes `state` (32 random bytes, base64url) and a verifier (32 random bytes, base64url, 43 characters), and sets the state cookie. It then answers `303` to `AUTHORIZE_URL?response_type=code&client_id=…&redirect_uri=…&code_challenge=<S256>&code_challenge_method=S256&state=…`.
  - **Disabled:** it answers `303 /operator?sign_in=unavailable`.
- `GET /operator/api/sign-in/callback?code=…&state=…` (or `?error=…&state=…`):
  1. Read the state cookie and always clear it.
  2. Compare `state` in constant time.
  3. `POST ZERO_SIGN_IN_TOKEN_URL`, default `AUTH_BASE_URL/v1/oauth/token`, as `application/x-www-form-urlencoded`: `grant_type=authorization_code`, `code`, `redirect_uri`, `client_id`, `code_verifier`. It has a 10 second timeout and a 64 KiB response limit.
  4. Take `access_token` from the JSON answer.
  5. Verify it with `ZeroSignIn::verify` and the operator grant, exactly like the `Operator` extractor.
  6. **On success:** set `access_token` with the same cookie as `POST /operator/api/session` and answer `303 /operator`.
  7. **Otherwise:** answer `303 /operator?sign_in=<reason>`:

| Reason | When |
|---|---|
| `cancelled` | zauth returned `error=access_denied` |
| `invalid_request` | The cookie is missing or expired, the state does not match, the code is missing, or zauth returned any other `error` |
| `not_signed_in` | The token endpoint answered 400 or 401, or the token failed verification |
| `not_an_operator` | The identity has no operator grant |
| `unavailable` | The flow is disabled, zauth is unreachable or answered 5xx, or its answer could not be read |

Each failure is logged with the reason only, never the code, verifier or token.

## Contract (console)

- `api.getSignInOptions()` sends one GET of `/operator/api/sign-in`. It returns `{redirect: true}` only for exactly that body; anything else, failures included, returns `{redirect: false}`. It is never retried.
- `startConsole` adds `redirect` to the locked phase. It asks for the options only when the console ends up locked.
- `signInResultNotice(search)` maps the `sign_in` query parameter to a notice. An unknown value maps to none. `boot` reads `location.search`, then strips the parameter with `history.replaceState`. When the console ends up locked without a notice of its own, that notice is shown.
- When `redirect` is true, the sign-in screen shows a block primary link, "Continue with zero sign in" (`href="/operator/api/sign-in/start"`). The token form sits under an "Or use an access token" divider, as zauth's OAuth section does. When it is false, the screen is unchanged.

## What zauth must add (recorded in the doc)

1. **Client registry:** `client_id=zpay-operator` with exactly one redirect URI (above). It is a public client, PKCE S256 is required, and its audience is `z-billing`.
2. **Authorize page** `GET https://zauth.zero.tech/oauth/authorize`:
   - An unknown client or a redirect URI that is not an exact match shows an error page and never redirects.
   - The user signs in, or reuses their zauth session.
   - zauth then redirects to the redirect URI with `code` and `state`, or with `error=access_denied` and `state` if the user cancels.
3. **Token endpoint** `POST /v1/oauth/token`, server to server with no CORS:
   - The code is single use, lives about 60 seconds, and is bound to the client, the redirect URI and the challenge.
   - `S256(code_verifier)` must equal the challenge.
   - It issues an access token with `aud: ["z-billing"]`, lasting at most 900 seconds, on a real session so introspection works.
   - It answers `{access_token, token_type: "Bearer", expires_in}`. Errors follow RFC 6749.
4. **zpay settings:** `ZERO_SIGN_IN_AUTHORIZE_URL`, `ZERO_SIGN_IN_CLIENT_ID`, `ZERO_SIGN_IN_REDIRECT_URI`, and optionally `ZERO_SIGN_IN_TOKEN_URL`.

## Work

- **Server** (rust-engineer subagent): a new `src/handlers/operator_sign_in.rs`, or a module directory if it would pass 500 lines.
  - Config fields with validation: `https` only, with `http` allowed only for localhost and 127.0.0.1, and no query or fragment on the authorize URL.
  - Mount the routes in `routes.rs`.
  - Add the module to `operator-app/check-coverage.py`'s scanned list, and the three routes to the `operator-session` entry in `operator-app/workflows.json`.
  - Integration tests in `tests/operator_sign_in.rs`, using wiremock and `support/zauth.rs`, following the crate's current layout.
- **Console** (me): `api.js` and `app.js` changes, the `style.css` divider, and tests in `signin.test.mjs`.
- **Docs** (me): the redirect flow section in `docs/operator-sign-in.md`, plus the settings and routes in `docs/operator-identity.md` and `docs/operator-console-live.md`.
- **Verify:**
  - `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test -p z-billing-service`.
  - The console build and node tests, `check-coverage.py`, and the packaging check.
  - A browser check against a stub zauth: start, then authorize, then callback, ending in the console.
- **Ship** with `git_ship`.
