---
name: Credentials list, remove and set-primary
overview: Make GET /v1/credentials list every email, wallet and OAuth sign-in method, fix the OAuth identity index, add email removal and real set-primary, and refuse removing an identity's last sign-in method.
created_at: 2026-12-09T03:20:53Z
author: fac532378ca61361938a48f48441f409f74f3a0908d4d91c4dc4916c1fd037ed
model: claude/claude-opus-5-5
machine: aura-rus753-fac5
todos:
- id: storage
  content: Add CF_EMAIL_CREDENTIALS_BY_IDENTITY and CF_SIGN_IN_SETTINGS column families and stored types
  status: pending
- id: oauth-index
  content: Store OAuthIdentityIndex in the OAuth identity index, with legacy-row repair
  status: pending
- id: list
  content: Implement list of emails, OAuth links and wallets with primary/verified
  status: pending
- id: remove
  content: Implement removal per method with the last-method lease, email promotion
  status: pending
- id: primary
  content: Implement set-primary and default primary
  status: pending
- id: server
  content: Wire the server handlers, error mapping and get_auth_method_count
  status: pending
- id: tests
  content: Unit tests, integration tests, stored_types coverage, zid-prove checks
  status: pending
- id: ship
  content: fmt, clippy, tests, prove-local, changelog, ship
  status: pending
---

# Credentials list, remove and set-primary

Make GET /v1/credentials list every email, wallet and OAuth sign-in method, fix the OAuth identity index, add email removal and real set-primary, and refuse removing an identity's last sign-in method.

## Todos

- [ ] Add CF_EMAIL_CREDENTIALS_BY_IDENTITY and CF_SIGN_IN_SETTINGS column families and stored types
- [ ] Store OAuthIdentityIndex in the OAuth identity index, with legacy-row repair
- [ ] Implement list of emails, OAuth links and wallets with primary/verified
- [ ] Implement removal per method with the last-method lease, email promotion
- [ ] Implement set-primary and default primary
- [ ] Wire the server handlers, error mapping and get_auth_method_count
- [ ] Unit tests, integration tests, stored_types coverage, zid-prove checks
- [ ] fmt, clippy, tests, prove-local, changelog, ship

<!-- end of generated header: edit below -->

## What is broken

`list_credentials` only reads OAuth links, and those never resolve: links are stored in `CF_OAUTH_LINKS` under `provider:provider_user_id`, but the identity index (`CF_OAUTH_LINKS_BY_IDENTITY`) stores the link id, and listing/revocation look up `provider:link_id`. Emails and wallets are never read. Set-primary is a stub and email removal is unsupported.

## Design

Reading goes to the records that already decide sign-in, so a listed method is one that works:

- **Emails**: the identity's email link in `CF_AUTH_LINKS` plus a new per-identity index `CF_EMAIL_CREDENTIALS_BY_IDENTITY` keyed `(identity_id, entry_id)` with the address sealed in the value (no address in the key, so prefix scans stay per identity). Attaching an email writes the index row in the same batch that claims the address. Each address is confirmed against `CF_AUTH_CREDENTIALS` (owner and verified flag).
- **OAuth**: the identity index value becomes `OAuthIdentityIndex { link_id, provider_user_id }`, so the link key is known. Rows written by earlier releases (a bare link id or subject) fail to decode as the new type; for those the link is found once by scanning `CF_OAUTH_LINKS` and the index row is rewritten.
- **Wallets**: `CF_WALLET_CREDENTIALS_BY_IDENTITY` (`"{identity_id}:{address}"`, hashed keys, so a scan reads the family) filtered to the identity, each confirmed against `CF_WALLET_CREDENTIALS`.

Removing deletes the method's records in one batch (credential, identity index, method claim, auth link when it is that method), so the address/account can be linked again later. Removing the account email promotes another attached email into the email link. A revoked legacy record is not listed.

Primary: a new `CF_SIGN_IN_SETTINGS` row per identity (`SignInSettings { primary, removal_lease_until }`). Without an explicit primary, the sign-up method is primary, else the oldest method. Removing the primary falls back the same way.

Last method: removal takes a short lease on the settings row by compare-and-swap, re-lists, refuses with `LastSignInMethod` (HTTP 409) when only one method is left, deletes, then releases. Self-sovereign identities always keep their Neural Key, so their last email/wallet/OAuth may go.

## API for the web app

- `GET /v1/credentials` returns `{ credentials: [{ method_type: "email"|"oauth"|"wallet", method_id, primary, verified, created_at, last_used_at }] }`; OAuth `method_id` is `google`, `x` or `epic_games`.
- `DELETE /v1/credentials/:method_type/:method_id` returns 204; 404 unknown, 409 `CONFLICT` last method or concurrent change.
- `PUT /v1/credentials/:method_type/:method_id/primary` returns `{ message, primary: {method_type, method_id} }`; 404 unknown.

## Proof

Unit tests in zid-methods cover listing, removing and set-primary for each method, legacy OAuth index rows and the last-method refusal. Integration tests over HTTP cover the same through the server, including an email attached by opening the captured verification link. prove-local runs RUN_MODE=prod, where the `log` and `capture` email modes are not allowed, so the added-email listing stays an integration test; zid-prove instead checks that an email sign-up and a wallet sign-up list their method and that deleting the only method is refused.
