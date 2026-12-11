---
name: zpay sign in like zauth
overview: Restyle the operator console's locked screen as zauth's sign-in card (the ZUI tokens and primitives plus the Inter font, display name "zero sign in"). Then sign operators in automatically from zauth's `zid.session` local session when it is present and valid, and fall back to the existing sign-in form otherwise, with no change to the server's token checks.
created_at: 2026-12-11T21:13:50Z
author: 5faa1642b93b6ebd30575550c03057b43c9ee967a21a1f197b9d19b7c2548365
machine: local
todos:
- id: start
  content: git_start_task; capture the before screenshot of the current locked console and the zauth reference
  status: completed
- id: fonts
  content: Vendor Inter woff2 with provenance; extend build.mjs, build_vendor.py, vercel.json, prebuilt script, operator_packaging.py, CSP, fixture server
  status: completed
- id: styles
  content: Mirror ZUI tokens/primitives and zauth auth/field/button/alert/wordmark CSS into style.css under .zid
  status: completed
- id: layout
  content: Build AuthLayout and the zauth-style SignInForm and loading screen in app.js with the display name 'zero sign in'
  status: completed
- id: zid-session
  content: Add zid.session reader, paste parser and clear helpers in api.js; startConsole auto sign-in and sign-out clearing in app.js
  status: completed
- id: tests
  content: Add signin.test.mjs (present/absent/expired/invalid/401/403/503/cookie) and build tests; register in ci.yml and package.json; update e2e heading
  status: completed
- id: docs
  content: Write docs/operator-sign-in.md; update operator-console-live.md, BUILD.md, NOTICE
  status: completed
- id: verify
  content: Run build, node tests, coverage and packaging checks; after screenshots and browser check of auto sign-in; publish preview
  status: completed
- id: ship
  content: git_ship through the merge queue and report to COO9
  status: in_progress
---

# zpay sign in like zauth

Restyle the operator console's locked screen as zauth's sign-in card (the ZUI tokens and primitives plus the Inter font, display name "zero sign in"). Then sign operators in automatically from zauth's `zid.session` local session when it is present and valid, and fall back to the existing sign-in form otherwise, with no change to the server's token checks.

## Todos

- [x] git_start_task; capture the before screenshot of the current locked console and the zauth reference
- [x] Vendor Inter woff2 with provenance; extend build.mjs, build_vendor.py, vercel.json, prebuilt script, operator_packaging.py, CSP, fixture server
- [x] Mirror ZUI tokens/primitives and zauth auth/field/button/alert/wordmark CSS into style.css under .zid
- [x] Build AuthLayout and the zauth-style SignInForm and loading screen in app.js with the display name 'zero sign in'
- [x] Add zid.session reader, paste parser and clear helpers in api.js; startConsole auto sign-in and sign-out clearing in app.js
- [x] Add signin.test.mjs (present/absent/expired/invalid/401/403/503/cookie) and build tests; register in ci.yml and package.json; update e2e heading
- [x] Write docs/operator-sign-in.md; update operator-console-live.md, BUILD.md, NOTICE
- [x] Run build, node tests, coverage and packaging checks; after screenshots and browser check of auto sign-in; publish preview
- [~] git_ship through the merge queue and report to COO9

<!-- end of generated header: edit below -->

## Where things stand

The sign-in UI lives on main in `operator-app/`: a React 18 console with no bundler. React is vendored as UMD and the code uses `React.createElement` only. The locked phase of `App` in `operator-app/src/assets/app.js` renders "Console locked" and a `SignInForm` where you paste a token. `api.js` exchanges that token once through `POST /operator/api/session`, and the server answers with an HttpOnly `access_token` cookie. The page is light-themed, with a strict CSP (`default-src 'none'`, no `font-src`). The earlier branch `aura/build-the-operator-billing-check-page-imp311` survives only as a wip ref, and all of it is already in main, so this work builds on main.

The server side does not change. It already verifies zero sign in tokens: EdDSA via JWKS, issuer, audience `z-billing` (refusing `zero-vault`), at most 900 s, introspection, then `OPERATOR_IDENTITY_IDS`. Its answers are 401 `not_signed_in`, 403 `not_an_operator` and 503 `sign_in_unavailable`.

## What zauth does (read at zauth `3330f42`, live on zauth.zero.tech)

- **Look:** `web/` is React 19 + Vite on `@cypher-asi/zui` (MIT, pinned at zui `9e3d587`, which ships TS source and CSS modules) and `@fontsource/inter` 5.3.1. It uses the dark theme with the cyan accent. The sign-in page is `AuthLayout`: a bordered `.auth-card` holding the `.auth-pane` (wordmark, `.auth-body` with an h1, `.auth-foot`) and, from 768px up, a decorative `.auth-art` panel. Fields are `.field` with a label and a ZUI Input. The submit is a ZUI primary Button with `btn btn-primary button-block`.
- **Token:** zauth stores the session in **localStorage `zid.session`** as JSON `{accessToken, refreshToken, sessionId, machineId, expiresAt (ms), method, signedInAt?}`, accepted by its `isSession` check (four strings and a numeric `expiresAt`). Sign-out clears it.
- **Cross-origin sharing:** zauth has none.
  - There is no cookie at all, and none on `.zero.tech`.
  - `returnTo` only allows paths inside the zauth app.
  - Framing is forbidden (`frame-ancestors 'none'`, `X-Frame-Options: DENY`).
  - A CORS preflight from `https://zpay.zero.tech` to `zauth.zero.tech/v1/*` gets no `Access-Control-Allow-Origin`.
  - Each zauth server issues one audience (`JWT_AUDIENCE`).

So zpay.zero.tech cannot read the session from zauth.zero.tech, and zauth offers no shared mechanism to use instead.

## Decisions

- **Reading the token:** zpay reads the same key and structure, `zid.session` checked with zauth's `isSession`, from its own origin's localStorage. That is what a zid sign-in on zpay.zero.tech, or a later zauth hand-off, leaves behind. The existing HttpOnly cookie session still comes first. A real cross-site hand-off needs a zauth change: an allowlisted return to `https://zpay.zero.tech/operator` that carries the `zid.session`, plus a `z-billing` audience. This is written down as the next step, not invented here.
- **Display name:** the name is exactly lowercase "zero sign in". zauth's `.wordmark-name` and art caption uppercase their text, so zpay turns that transform off for the name.
- **No tabs:** zauth's tab bar is left out because zpay has one sign-in method.
- **Scope of the restyle:** the zauth look is scoped under a `.zid` wrapper on the sign-in and loading screens only. The catalog keeps its current light styles.
- **Fonts:** Inter 400, 500, 600 and 700 (latin woff2) are vendored with provenance like React, and the CSP gains `font-src 'self'`. ZUI CSS is mirrored by hand into `style.css`: no URLs, an attribution comment, and NOTICE entries for MIT and OFL.
- **What zpay stores:** zpay never writes a token. A pasted token or `zid.session` JSON is used once and not saved. Sign-out also removes `zid.session` from zpay's origin, as zauth's own sign-out does. A stored session the server rejects with 401 or 403 is left alone, because zpay cannot refresh it.
- **When auto sign-in runs:** once per page load. It does not run after a sign-out or a mid-session lock.

## Phase 1: Look

- Add a section to `operator-app/src/assets/style.css`, scoped under `.zid`. It holds ZUI's dark and cyan tokens (from `tokens.css` and `themes.css`), the base and reset rules the card needs, and the Button, Input, Heading, Text and Spinner rules under stable names (`.zui-button`, `.zui-input` and so on). It also holds zauth's `auth.css` and the `.wordmark`, `.field`, `.btn`, `.alert` and `.hint` rules from `styles.css`. Add `@font-face` rules with relative `./inter-latin-<w>-normal.woff2` URLs. CSS must not contain `scheme://` text anywhere, because the packaging check rejects it.
- In `app.js`, add an `AuthLayout` that copies zauth's markup: a brand wordmark with the zauth SVG mark and the name "zero sign in", an `.auth-body`, an `.auth-foot` reading "zero sign in by zero.tech" and "zpay operator console", and the `.auth-art` grid, glow, mark and caption.
- Also in `app.js`, rebuild `SignInForm` with zauth primitives: the h1 "Sign in", a secondary line "to the zpay operator console", a "Access token" field with a hint, a block primary button with a busy spinner, and an `.alert.alert-error` in reserved space. Render the loading phase inside the same layout ("Checking your zero sign in session…") so nothing flashes.
- Plumbing for the font assets:
  - Add `@fontsource/inter` 5.3.1 to `package.json`, `package-lock.json` and `vendor/provenance.json` with its integrity, plus each file's sha512 in `vendor/fontsource-inter/`.
  - Allow scoped packages in `build.mjs` `verifyVendor` through a provenance `dir`, and add the outputs to `VENDOR_OUTPUTS`.
  - Teach `vendor/build_vendor.py` the font files.
  - Update the asset regex in `vercel.json`.
  - Update the `ASSETS` lists in `scripts/build-vercel-prebuilt.sh` (both places) and in `tests/operator_packaging.py`, and add one font-reference self-test there.
  - Add `font-src 'self'` to the `src/index.html` CSP, and to the CSP and the woff2 asset regex in `fixture-server.mjs`.

## Phase 2: Auto sign-in

In `api.js` (pure and importable in Node), add:
- `ZID_SESSION_KEY = 'zid.session'` and `isZidSession(value)`, which mirrors zauth's check exactly.
- `readZidSession(storage, now)`, which returns `{status: 'absent' | 'invalid' | 'expired' | 'present', accessToken?}`. Storage that throws counts as absent. `expiresAt <= now` counts as expired. A token that fails `normalizeAccessToken` counts as invalid.
- `clearZidSession(storage)` and `accessTokenFromInput(text)`, which accepts a raw JWT or a pasted `zid.session` JSON.

Update the header comment to match.

In `app.js`, add a pure async `startConsole(api, storage, now)` that the tests can drive:
1. Run `openConsole()` against the cookie.
2. On a lock error, read `zid.session`. If it is `present`, call `api.signIn(token)` once, then `openConsole()`. If it is absent, invalid or expired, send nothing.
3. Return either a ready phase or a locked phase with a notice: expired, not accepted (401), not an operator (403), or unavailable (503).

`App` uses this on boot, `onSignOut` clears `zid.session`, and `boot()` passes a guarded `localStorage`.

## Phase 3: Tests, docs, verification

- Add `operator-app/signin.test.mjs` and register it in the `ci.yml` list and the `package.json` test script. It covers:
  - a token present and valid, which signs in with exactly one GET and one bearer POST, and no prompt;
  - no token, which sends zero POSTs and shows the form;
  - an expired token, which sends zero POSTs and shows the expired notice;
  - malformed JSON or the wrong shape;
  - a 401 from the server;
  - a 403 for someone who is not an operator, which shows that message;
  - a 503;
  - a cookie session that already passes, which never touches storage;
  - `accessTokenFromInput`, and sign-out clearing the key.

  Extend the build tests in `test.mjs` for font provenance and the CSP.
- Update `e2e/test_browser.py` so the locked screen expects the new heading and wordmark.
- Write `docs/operator-sign-in.md`: the look and its sources, the token mechanism and the zauth findings with evidence, why zpay reads `zid.session` on its own origin, the zauth change needed for cross-site SSO, and the tests. Update the relevant sections of `docs/operator-console-live.md`, `operator-app/BUILD.md` and `NOTICE`.
- Verify by running `node operator-app/build.mjs`, the CI `node --test` list, `python3 operator-app/check-coverage.py` and `python3 tests/operator_packaging.py` (self-tests). Run `scripts/build-vercel-prebuilt.sh` if the tools are present; otherwise CI covers it on the PR.
- Take before and after screenshots with headless Chromium at `~/.cache/ms-playwright/chromium-1255/chrome-linux64/chrome` against `fixture-server.mjs` with no grant, and a reference shot of zauth.zero.tech/signin. Save them under `docs/images/`. Check auto sign-in in a real browser on a best-effort basis (seed `zid.session` and stub the session POST on loopback), publish the preview port, and then ship with `git_ship`.

## What could go wrong

- A packaging or route mismatch could break the deploy. PR CI runs the prebuilt build and `operator_packaging.py`, so that is caught before merge.
- Production auto sign-in only works once a zauth deployment issues `z-billing` tokens and something writes `zid.session` on zpay.zero.tech. Until then, the cookie and paste flows behave exactly as before.
