---
name: SIWE nonces for wallet sign-in, sign-up and linking
overview: Replace the text-matching wallet login and the proof-less wallet link with Sign-In with Ethereum (EIP-4361) messages over server-issued, single-use, short-lived nonces stored in the shared database, checking domain, URI, chain, expiry and signer.
created_at: 2026-12-09T02:03:35Z
author: 7ac3f60d0ae25ac51ebd0dc1ba7894beef46baf609672914891110893b9f4808
model: claude/claude-opus-5-5
machine: aura-rus734-7ac3
todos:
- id: siwe
  content: Add EIP-4361 message type, formatter and parser in zid-methods (siwe.rs) with unit tests
  status: pending
- id: nonce
  content: Add wallet_nonces column family, WalletAuthConfig, nonce issue/verify/consume service and cleanup
  status: pending
- id: flows
  content: Rewire wallet sign-in, sign-up and link in zid-methods to the nonce flow; trim old unchecked APIs
  status: pending
- id: server
  content: zid-server handlers, routes, request/response types, error mapping and config loader
  status: pending
- id: bin
  content: Update zid-bin desktop wallet linking to the new API
  status: pending
- id: tests
  content: Service tests (success, replay, wrong domain, expired, wrong signer, link without proof) and Postgres cross-instance test
  status: pending
- id: ship
  content: fmt, clippy -D warnings, tests; changelog if present; ship through the merge queue
  status: pending
---

# SIWE nonces for wallet sign-in, sign-up and linking

Replace the text-matching wallet login and the proof-less wallet link with Sign-In with Ethereum (EIP-4361) messages over server-issued, single-use, short-lived nonces stored in the shared database, checking domain, URI, chain, expiry and signer.

## Todos

- [ ] Add EIP-4361 message type, formatter and parser in zid-methods (siwe.rs) with unit tests
- [ ] Add wallet_nonces column family, WalletAuthConfig, nonce issue/verify/consume service and cleanup
- [ ] Rewire wallet sign-in, sign-up and link in zid-methods to the nonce flow; trim old unchecked APIs
- [ ] zid-server handlers, routes, request/response types, error mapping and config loader
- [ ] Update zid-bin desktop wallet linking to the new API
- [ ] Service tests (success, replay, wrong domain, expired, wrong signer, link without proof) and Postgres cross-instance test
- [ ] fmt, clippy -D warnings, tests; changelog if present; ship through the merge queue

<!-- end of generated header: edit below -->

## Flow

Every wallet flow becomes two calls: ask the server for a nonce (bound to purpose, address, wallet type, chain and, for linking, the signed-in identity), then send back the EIP-4361 message signed by the wallet. The server returns the full message ready to sign, but verification parses whatever message the client signed and checks its fields, so standard SIWE client libraries also work.

| Purpose | Nonce | Verify |
|---|---|---|
| Sign in | `POST /v1/auth/wallet/nonce` | `POST /v1/auth/login/wallet` |
| Sign up | `POST /v1/identity/wallet/challenge` | `POST /v1/identity/wallet/verify` |
| Link | `POST /v1/credentials/wallet/nonce` (auth) | `POST /v1/credentials/wallet` (auth) |

## Nonce storage

Nonce records live in a new column family `wallet_nonces` in the existing storage (the `zid_kv` table in Postgres), so any Vercel instance can verify a nonce another issued. Consumption is atomic across instances: after every check passes, the server claims `wallet:<nonce>` in `used_nonces` with `put_if_absent` (Postgres `ON CONFLICT DO NOTHING`), then deletes the record. A second use finds no record or loses the claim. The cleanup task (and `/cron/cleanup`) removes expired records.

## Checks on verify

- The message parses as EIP-4361 (Ethereum, or the same format with "Solana account" for Solana wallets).
- The nonce exists, matches the purpose, and for linking was issued to the same identity.
- The nonce is not past its server-side expiry (default 300 s), the message `Expiration Time` is in the future and `Not Before`/`Issued At` are not in the future (60 s skew).
- Domain equals the configured domain (`zauth.zero.tech` by default), the URI's authority equals the domain, version is `1`.
- Address and chain ID equal the ones the nonce was issued for; chain must be in the allowed list.
- The signature recovers to the address (EIP-191 personal_sign) or verifies (Ed25519 for Solana).

## Configuration

`WALLET_AUTH_DOMAIN` (default `zauth.zero.tech`), `WALLET_AUTH_URI` (default `https://<domain>`), `WALLET_AUTH_CHAIN_IDS` (comma list, default `1`), `WALLET_AUTH_NONCE_TTL_SECS` (default 300, max 3600). Loaded in zid-server into `zid_methods::WalletAuthConfig` and given to `AuthMethodsService`.

## Code changes

- `zid-methods/src/siwe.rs`: EIP-4361 message type, formatter and strict parser.
- `zid-methods/src/service/wallet_nonce.rs`: issue, verify and consume nonces.
- `zid-methods/src/service/wallet.rs`: sign-in and link take a signed message; the old unchecked `authenticate_wallet_by_address`, the challenge-based `authenticate_wallet` and `attach_wallet_credential` leave the public surface and the trait.
- `zid-methods/src/service/identity_creation.rs`: wallet sign-up uses the nonce flow; refuses wallets already linked through either index.
- `zid-server`: new handlers and request/response types, error mapping, config loader.
- `zid-bin`: the desktop wallet tab fetches the message to sign before linking.

## Decisions

- Nonces are bound to the address at issue time (the web app knows the connected address before signing); this also prevents a nonce issued for one wallet from being used with another.
- Smart-contract wallets (EIP-1271) are not supported: they need an RPC call to the chain.
- Solana wallets keep working with the same message format (chain ID `mainnet`).
- Errors: bad message or field mismatch -> 400 `INVALID_REQUEST`; wrong signer -> 400 `INVALID_SIGNATURE`; expired nonce -> 400 `CHALLENGE_EXPIRED`; unknown or reused nonce -> 400 `INVALID_REQUEST`.

## Tests

Service-level tests over in-memory storage with real secp256k1 keys: sign-in success, sign-up success, replay, wrong domain, wrong URI, wrong chain, expired (fixed clock), wrong signer, link without proof, link with another identity's nonce, nonce of another purpose. A Postgres integration test shows a nonce issued by one service instance is verified by another and cannot be replayed. Parser unit tests and config loader tests.
