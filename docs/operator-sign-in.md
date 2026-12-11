# zero sign in on the operator console

The operator console at `https://zpay.zero.tech/operator` signs operators in
with **zero sign in**, the sign-in served by zauth (zauth.zero.tech, which
wraps zid). This page records how the sign-in screen mirrors zauth, how an
existing zero sign in session signs an operator in automatically, and why it
works the way it does. The server checks are unchanged; see
[operator-identity.md](operator-identity.md).

| Before | After | zauth.zero.tech (reference) |
|---|---|---|
| ![Before](images/operator-sign-in-before.png) | ![After](images/operator-sign-in-after.png) | ![zauth](images/zauth-sign-in-reference.png) |

## The look

The locked and loading screens are zauth's signed-out shell (`AuthLayout`):
one bordered card on the dark page, the wordmark at the top, the step at the
bottom, a footnote row, and from 768px up the decorative grid, glow and mark
panel. Fields, the block primary button, the spinner and the alert dot are
zauth's, on the ZUI dark theme with the cyan accent and the Inter typeface.

- **Sources** (read, not depended on): zauth `web/src` at
  [`3330f42`](https://github.com/cypher-asi/zauth/tree/3330f42497df634fc48985e8824795c0c5cecf72/web/src)
  (`auth.css`, `styles.css`, `components/AuthLayout.tsx`, `Wordmark.tsx`,
  `Field.tsx`, `Button.tsx`, `Alert.tsx`) and ZUI
  ([`cypher-asi/zui`](https://github.com/cypher-asi/zui) at `9e3d587`, the
  commit zauth pins): `styles/tokens.css`, `themes.css` and the Button, Input,
  Heading, Text and Spinner modules. Both are MIT.
- **Why mirrored, not imported.** ZUI is not published to npm; zauth installs
  it from a GitHub tarball, and it ships TypeScript source and CSS modules
  that need Vite to build. The console has no bundler and no install step
  (vendored React 18 UMD, an offline integrity-checked build, a strict CSP),
  and zauth runs React 19. So the tokens and rules are copied by hand into
  the `.zid` section of `operator-app/src/assets/style.css`, with ZUI's
  module classes named `zui-*`. Only the sign-in and loading screens carry
  `.zid`; the workflow catalog keeps its own styles.
- **Font.** Inter 5.3.1 from `@fontsource/inter` (the package zauth uses),
  latin subset, weights 400 to 700, vendored with npm integrity and per-file
  sha512 in `operator-app/vendor/provenance.json` like React. The CSP gains
  `font-src 'self'`; `vercel.json` serves the four faces as fingerprinted
  immutable assets.
- **Name.** The display name is exactly `zero sign in`, lowercase. zauth
  uppercases its wordmark and art caption, so that transform is turned off
  for the name. The footer reads "zero sign in by zero.tech" (zauth: "zid by
  zero.tech").
- **Left out on purpose.** zauth's method tabs (Keys on this device, Email,
  Wallet), OAuth buttons and sign-up links: zpay does not create zero sign in
  sessions itself, so its one step is the token.

## Automatic sign-in

On each page load (`startConsole` in `operator-app/src/assets/app.js`):

1. **The cookie session.** `GET /operator/api/session` with the console's
   HttpOnly `access_token` cookie, as before. A pass loads the catalog;
   nothing else is read.
2. **zauth's stored session.** If that locks (401, 403 or no answer), the
   console reads `localStorage["zid.session"]` on its own origin. When the
   value has zauth's shape and an unexpired access token, the console sends it
   **once** as `POST /operator/api/session` with `Authorization: Bearer`, with
   no prompt. The server verifies it exactly like any zero sign in token
   (EdDSA via JWKS, issuer, audience `z-billing`, at most 900 seconds,
   introspection) and then checks `OPERATOR_IDENTITY_IDS`. On 200 it sets the
   cookie and the catalog loads.
3. **Otherwise the sign-in screen**, with a notice that says why:

| Stored `zid.session` | Requests | Screen |
|---|---|---|
| Missing, unreadable, not zauth's shape, or a token that is not a JWT | 1 GET | Sign in, no notice |
| `expiresAt` passed (or within 10 seconds) | 1 GET | Sign in, "session has expired" |
| Token refused by zero sign in (401) | 1 GET, 1 POST | Sign in, "did not accept this token" |
| Signed in, not in `OPERATOR_IDENTITY_IDS` (403) | 1 GET, 1 POST | Sign in, "not an authorized operator" |
| zero sign in unreachable (503) | 1 GET, 1 POST | Sign in, "could not be checked right now" |
| Valid, operator | 1 GET, 1 POST, 1 GET catalog | The console |

Nothing is retried. zpay never writes a token: the exchanged token lives only
in the HttpOnly cookie, and a stored session that was refused is left alone
(zpay cannot refresh it; zauth can). **Sign out** removes `zid.session` from
zpay's origin, as zauth's own sign-out does, and clears the cookie with
`DELETE /operator/api/session`. The automatic step runs once per page load,
not after a sign-out or a mid-session lock.

The sign-in form's "Access token" field takes a raw access token or a whole
`zid.session` value (the JSON zauth stores); an expired or malformed value is
refused locally and nothing is sent.

### The token format

Exactly zauth's (`web/src/session/storage.ts` at `3330f42`): key
`zid.session`, JSON

```json
{"accessToken":"<jwt>","refreshToken":"…","sessionId":"<uuid>","machineId":"<uuid>","expiresAt":1800000000000,"method":"email","signedInAt":1799999940000}
```

accepted by zauth's `isSession` rule: four string fields and a numeric
`expiresAt` (milliseconds since the epoch); `method` and `signedInAt` are not
required. zpay reads only `accessToken` and `expiresAt`.

## Why zpay reads `zid.session` on its own origin

zauth gives other sites no way to read its session today (checked at zauth
`3330f42` and against the live zauth.zero.tech):

- **Storage is origin-bound.** The session is in `localStorage` on
  `zauth.zero.tech`. Browsers never let `zpay.zero.tech` read another
  origin's localStorage.
- **No shared cookie.** zauth sets no cookie at all, on `.zero.tech` or
  elsewhere; its API takes bearer tokens only.
- **No cross-site redirect.** Sign-in's `returnTo` accepts only paths inside
  the zauth app.
- **No silent auth by frame.** zauth sends `frame-ancestors 'none'` and
  `X-Frame-Options: DENY`.
- **No cross-origin API.** A CORS preflight from `https://zpay.zero.tech` to
  `https://zauth.zero.tech/v1/auth/refresh` gets no
  `Access-Control-Allow-Origin` (`CORS_ALLOWED_ORIGINS` does not list zpay).
- **One audience per server.** zauth issues `JWT_AUDIENCE` (default
  `zero-vault`) for every token; zpay accepts only `z-billing`.

So the console reads zauth's exact key and structure where a browser lets it:
zpay.zero.tech's own localStorage. Anything that leaves a zero sign in session
there (a zero sign in step served on zpay.zero.tech, or the zauth hand-off
below) signs the operator in with no prompt, and no zpay-specific token
format exists to migrate later.

### What zauth needs for cross-site sign-in

For "signed in at zauth.zero.tech, open zpay, already in", zauth has to add
one of these; zpay needs no further change for either:

1. **A hand-off redirect (recommended).** Allow `https://zpay.zero.tech/operator`
   as a sign-in return target. After sign-in, zauth posts the access token to
   `POST https://zpay.zero.tech/operator/api/session` as a bearer header (the
   exchange zpay already serves), or returns to a zpay page that writes
   `zid.session` in zpay's origin.
2. **CORS for zpay.** Add `https://zpay.zero.tech` to zauth's
   `CORS_ALLOWED_ORIGINS`, so a zpay page holding a `zid.session` can refresh
   it at zauth.

Either way, the tokens must carry the `z-billing` audience: a zauth deployment
with `JWT_AUDIENCE=z-billing` set as zpay's `AUTH_BASE_URL`
([operator-identity.md](operator-identity.md#what-production-still-needs)).
Until then the cookie and paste flows work exactly as before.

## Tests

- `operator-app/signin.test.mjs`: zauth's key and shape; token present (one
  bearer POST, no prompt, never written back), absent, expired, malformed,
  refused (401), not an operator (403), unavailable (503), a cookie session
  that already passes (storage never read), a network failure, pasted input,
  and sign-out clearing the key.
- `operator-app/test.mjs`: font provenance and its vendor directory, the CSP
  `font-src 'self'`, and `style.css` loading only the vendored faces.
- `tests/operator_packaging.py`: the packaged shell reaches the four fonts
  only as fingerprinted, allowlisted assets.
- `operator-app/e2e/test_browser.py`: the locked console shows the zero sign
  in screen and sends no actions.
