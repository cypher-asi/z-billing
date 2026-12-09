---
name: OAuth state binding, PKCE and sign-up
overview: Bind every OAuth state to its purpose (sign-in or link), the identity that started a link and the browser via a PKCE S256 verifier; make state single-use across instances; create the identity on first OAuth sign-in; make X work.
created_at: 2026-12-09T02:04:03Z
author: a57265634562fe3c7261c7b441f35fa02dddaea969ac892bc1d2e73bd69b0c9a
model: claude/claude-opus-5-5
machine: aura-rus736-a572
todos:
- id: types
  content: State model, PKCE module, auth URL + token exchange changes
  status: pending
- id: service
  content: Verify/claim state, sign-in creates identity, link checks ownership
  status: pending
- id: server
  content: API request/response fields and error mapping
  status: pending
- id: tests
  content: Attack-path and X end-to-end tests
  status: pending
- id: ship
  content: fmt, clippy, tests, ship
  status: pending
---

# OAuth state binding, PKCE and sign-up

Bind every OAuth state to its purpose (sign-in or link), the identity that started a link and the browser via a PKCE S256 verifier; make state single-use across instances; create the identity on first OAuth sign-in; make X work.

## Todos

- [ ] State model, PKCE module, auth URL + token exchange changes
- [ ] Verify/claim state, sign-in creates identity, link checks ownership
- [ ] API request/response fields and error mapping
- [ ] Attack-path and X end-to-end tests
- [ ] fmt, clippy, tests, ship

<!-- end of generated header: edit below -->

## State model
- `OAuthState` gains `purpose` (`SignIn` | `Link`) and `code_challenge`; `used` is dropped. Field order keeps the old prefix (state, nonce, identity_id, provider, created_at, expires_at) so cleanup can read both old and new rows through a private prefix struct, and never stalls on pre-deploy rows.
- Callback checks: the state must exist, be claimed exactly once (atomic `put_if_absent` marker in `CF_USED_NONCES`, which works across Vercel instances on Postgres and is cleaned by the existing nonce cleanup), be unexpired (10 min TTL), match the provider, match the expected flow (`SignIn` needs no identity; `Link(id)` needs purpose Link and the same identity) and the PKCE verifier must hash (S256) to the stored challenge. Any attempt consumes the state.

## PKCE and browser binding
- Initiate generates a 43-char verifier, stores only its S256 challenge, sends `code_challenge` + `code_challenge_method=S256` in every auth URL (Google, X, Epic) and returns `code_verifier` to the browser.
- The browser keeps `state` + `code_verifier` (sessionStorage), checks the returned `state` matches, and posts `code`, `state`, `code_verifier`. The server forwards the verifier to the token endpoint.
- X and Epic token calls use HTTP Basic client auth (X requires it); X user info is read from its `data` wrapper.

## Sign-in / link logic
- Sign-in with no existing link creates the identity (`create_identity_via_oauth`, fixed to store `link_id` in the by-identity index and to write the link with `put_if_absent`).
- Link refuses a provider account already linked to another identity (409).
- Server maps OAuth state errors to 400.

## Tests
- Service tests with in-memory storage and a local mock X provider: sign-up then sign-in, link-state on sign-in, sign-in state on link, link state for another identity, missing/wrong verifier, replay, expiry, provider mismatch, account linked elsewhere, PKCE sent to X token endpoint with Basic auth.
