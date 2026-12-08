---
name: Live operator console backend and browser side
overview: Serve a live workflow catalog and Operator-gated action endpoints from production zpay, let the browser console accept live sessions and exchange a zero sign in token for an operator cookie, and tighten CORS and checkout return URLs so production fails closed.
created_at: 2026-12-08T23:09:53Z
author: de2bcd86399dd15b21cd7a94f7ef8849f39d0cde6b48006411ab96451efe0806
model: claude/claude-opus-5-5
machine: aura-eng130-de2b
todos:
- id: config
  content: FRONTEND_URL optional/validated, CORS strict, StripeClient test base URL, SignedIn.expires_at
  status: pending
- id: console-api
  content: 'operator_console.rs: workflows catalog + actions (reads, live checkout, portal) gated by Operator; productionize stripe/client/live.rs; remove live prototype'
  status: pending
- id: session-exchange
  content: POST/DELETE /operator/api/session cookie exchange
  status: pending
- id: billing-check
  content: Switch /operator/billing-check to Operator check
  status: pending
- id: rust-tests
  content: 'Rust tests: console gating, live/test separation, cookie exchange, CORS, FRONTEND_URL; migrate stripe_test_mode/operator_check'
  status: pending
- id: operator-app
  content: api.js/app.js live mode, banner, url links, sign-in form; node tests; workflows.json + check-coverage.py
  status: pending
- id: docs
  content: 'Docs: operator-console-live.md and updates to existing docs with Decisions'
  status: pending
- id: ship-verify
  content: Run full checks, ship via merge queue, verify zpay.zero.tech after deploy
  status: pending
---

# Live operator console backend and browser side

Serve a live workflow catalog and Operator-gated action endpoints from production zpay, let the browser console accept live sessions and exchange a zero sign in token for an operator cookie, and tighten CORS and checkout return URLs so production fails closed.

## Todos

- [ ] FRONTEND_URL optional/validated, CORS strict, StripeClient test base URL, SignedIn.expires_at
- [ ] operator_console.rs: workflows catalog + actions (reads, live checkout, portal) gated by Operator; productionize stripe/client/live.rs; remove live prototype
- [ ] POST/DELETE /operator/api/session cookie exchange
- [ ] Switch /operator/billing-check to Operator check
- [ ] Rust tests: console gating, live/test separation, cookie exchange, CORS, FRONTEND_URL; migrate stripe_test_mode/operator_check
- [ ] api.js/app.js live mode, banner, url links, sign-in form; node tests; workflows.json + check-coverage.py
- [ ] Docs: operator-console-live.md and updates to existing docs with Decisions
- [ ] Run full checks, ship via merge queue, verify zpay.zero.tech after deploy

<!-- end of generated header: edit below -->

## Backend: the live console API

A new module `crates/z-billing-service/src/handlers/operator_console.rs` is always mounted and every route takes the `Operator` extractor, so 401/403/503 come from the same rule as `GET /operator/api/session`.

- `GET /operator/api/workflows` returns the live catalog in the exact shape the console already validates (`id`, `title`, `category`, `kind`, `description`, `evidence`, `routes`).
- `POST /operator/api/actions/:id` takes exactly `{"confirm":bool}` as JSON. Reads need `false`, writes need `true`. Responses are `{status, evidence, mode:"live", url?}` with `Cache-Control: no-store` and `x-zpay-stripe-mode: live`.
- Live workflows act on the operator's own native account, `UserId::from_uuid(identity_id)`:
  - reads: `live-account` (plan, balance, subscription, Stripe customer linked), `live-transactions` (last 10 ledger rows), `live-readiness` (which live settings are set, by name only). Reads use the store directly, so no due grants get written.
  - writes: `live-credit-purchase` (hosted Checkout, USD 5.00 once for 500 credit cents), `live-pro-subscription` (hosted Checkout on `STRIPE_PRICE_PRO`, verified at Stripe as a live USD 20 monthly price), `live-billing-portal` (hosted Customer Portal to manage or cancel).
- Checkout goes through `stripe/client/live.rs`, which is now built in production. It refuses any key that is not `sk_live_`/`rk_live_`, checks that the returned session has `livemode: true`, the expected amount and customer, and a `checkout.stripe.com` URL. It uses a per-click idempotency key in place of the old `BILLING_LIVE_RUN_ID`. A live action never falls back to the test account.
- When the operator's account has no Stripe customer, one is created in live mode with `metadata[user_id]` and saved, as the zero-pro flow already does. An existing customer is checked at Stripe (live, not deleted, metadata user matches).
- Settlement stays with the existing signed `/webhooks/stripe` handler. A hosted URL is not proof of payment, and the console says so.
- The test-only supervised prototype (`handlers/live.rs`, `live_customer.rs`, `live_evidence.rs`, `tests/operator_live_billing.rs`) is removed. Its proxy secret and holder gate is a second rule for operators.

## One rule for operators

`/operator/billing-check` (test mode) uses the `Operator` extractor in place of `AuthUser` plus `BILLING_CHECK_ACCOUNT_ID`. The account is the operator's own identity. The exact-origin POST guard and the test-only Stripe selection stay as they are.

## Getting the token to zpay.zero.tech

- `POST /operator/api/session` with `Authorization: Bearer <zero sign in token>` runs the full Operator check. Only on 200 does it set `access_token` as `HttpOnly; Secure; SameSite=Strict; Path=/operator`, with Max-Age running to the token's `exp`. 401/403/503 set nothing.
- `DELETE /operator/api/session` clears the cookie.
- The locked console page gets a "Sign in with a zero sign in access token" form that calls this once, and a sign-out button. The docs describe what zero sign in has to provide for a seamless flow: a z-billing audience token, or setting the cookie itself.

## Config hardening

- `FRONTEND_URL` becomes optional and validated: https, or http for localhost only. It is refused (and logged by name) when it points at localhost while the Stripe key is live. If it is missing, every checkout or portal route, user or console, answers 503 and logs `FRONTEND_URL`. The localhost fallback goes away.
- `CORS_ORIGINS` lists exact origins only. When unset, no cross-origin access is allowed. `*` and malformed entries are dropped and logged.

## Browser console

- `api.js` accepts `mode: "live"` or `"fixture"` and returns the mode. It accepts an optional action `url` only on `https://checkout.stripe.com/` or `https://billing.stripe.com/`. It adds `signIn(token)` and `signOut()`.
- `app.js` shows a mode banner (LIVE: real Stripe charges and production data, or FIXTURE). Labels and confirmation text follow the mode, Stripe links open from the result, and the locked page offers the token sign-in form.
- Fixture behaviour and its tests keep working.

## Tests and docs

- Rust tests run against a wiremock zauth and wiremock Stripe (a base URL override that exists only in tests). They cover 401/403/503 on every console route, a strict body, live key enforcement (a test key in the live slot means 503, and no request reaches Stripe), the livemode check on returned sessions, cookie exchange, CORS, and FRONTEND_URL. `stripe_test_mode` and `operator_check` move to zero sign in tokens.
- Node tests cover the live session, mode labels, the url allowlist and sign-in.
- `check-coverage.py` and `workflows.json` cover the new routes.
- Docs: a new `docs/operator-console-live.md`, plus updates to `operator-identity.md`, `operator-stripe-modes.md`, `operator-billing-check.md` and `operator-console-run.md`, with a Decisions section.

## Ship and verify

Ship through the merge queue. After deploy, check zpay.zero.tech with curl only: the shell loads, the session answers 401 without a token, and the workflow and action routes refuse unauthenticated calls. No real charge is made and no setting is changed.
