---
name: Optional Stripe test account for the operator console
overview: Add an optional, fully separate Stripe test account (own key, webhook secret and price) that powers the console's billing-check page and a test-only webhook. Its data goes to livemode-tagged tables that live billing never reads. Live billing stays unchanged and remains the default.
created_at: 2026-12-08T22:46:55Z
author: da9af1b92ba1ba07c8871a3acf5d641a95e9fe9d9031f192d9a57d4e34f41d0a
model: claude/claude-opus-5-5
machine: aura-eng128-da9a
todos:
- id: config
  content: Add test-mode config fields, AppState.stripe_test and the selection function with unit tests
  status: pending
- id: migration
  content: Add migration 0017 with stripe_test_events and stripe_test_customers (livemode CHECK false)
  status: pending
- id: webhook
  content: 'Add the test-mode module: POST /webhooks/stripe/test, recording and readback queries'
  status: pending
- id: operator
  content: Route billing-check through the separate test account with a TEST MODE banner and header
  status: pending
- id: tests
  content: Integration tests for both modes and missing keys, plus PostgreSQL tests for storage separation
  status: pending
- id: docs
  content: Docs, workflow catalog and coverage check
  status: pending
- id: ship
  content: Run full checks, ship through the merge queue, verify the deploy and /health
  status: pending
---

# Optional Stripe test account for the operator console

Add an optional, fully separate Stripe test account (own key, webhook secret and price) that powers the console's billing-check page and a test-only webhook. Its data goes to livemode-tagged tables that live billing never reads. Live billing stays unchanged and remains the default.

## Todos

- [ ] Add test-mode config fields, AppState.stripe_test and the selection function with unit tests
- [ ] Add migration 0017 with stripe_test_events and stripe_test_customers (livemode CHECK false)
- [ ] Add the test-mode module: POST /webhooks/stripe/test, recording and readback queries
- [ ] Route billing-check through the separate test account with a TEST MODE banner and header
- [ ] Integration tests for both modes and missing keys, plus PostgreSQL tests for storage separation
- [ ] Docs, workflow catalog and coverage check
- [ ] Run full checks, ship through the merge queue, verify the deploy and /health

<!-- end of generated header: edit below -->

## Where things stand

In production, live billing is the existing API (`/v1/*`, `/api/subscriptions/*`, `/webhooks/stripe`), which uses `STRIPE_API_KEY` and `STRIPE_WEBHOOK_SECRET`. The console's only Stripe surface is the env-gated billing-check page (`handlers/operator.rs`), and today it only mounts when the main key is `sk_test_`. The React shell is locked and makes no Stripe calls.

## Design

- **Config and state.** `ServiceConfig` gets `stripe_test_api_key` (`STRIPE_TEST_API_KEY`) and `stripe_test_webhook_secret` (`STRIPE_TEST_WEBHOOK_SECRET`). `AppState` gets `stripe_test: Option<Arc<StripeClient>>`, built by one pure function. That function refuses a key without the `sk_test_`/`rk_test_` prefix and a webhook secret equal to the live one. When the key is unset, refused or empty, the value is `None`, nothing else changes, and no route mounts. The test price is `STRIPE_TEST_PRICE_PRO` and is checked at Stripe with the existing `validate_operator_price`, which requires `livemode: false`.
- **Billing-check page.** It mounts when `BILLING_CHECK_*` is valid and a test account exists: either `stripe_test` or, as before, a main key that is `sk_test_`. With `stripe_test` set ("separate test account"), checkout, portal and readback use only the test client, the test price and the test tables. They never touch the native account, its Stripe customer or its balance. The sandbox path, where the whole deployment runs on a test key, keeps today's behaviour.
- **Mode always visible.** Every billing-check response carries `x-zpay-stripe-mode: test` and a TEST MODE banner that names which test account is in use. Readback in separate mode shows only test records, labelled as test-mode Stripe records that are not real charges.
- **Test webhook.** `POST /webhooks/stripe/test` is mounted only when the test key and test webhook secret are both set. It verifies with the test secret and rejects any event whose `livemode` is not exactly `false`. It records the event in `stripe_test_events` (idempotent on the event id) and maps customer to user in `stripe_test_customers`. Both tables have a `livemode` column constrained to false. The live `/webhooks/stripe` endpoint is unchanged, and test events signed with the test secret fail its signature check.
- **Migration.** `0017_stripe_test_mode.sql` only creates the two new tables. No live code reads or writes them, so live billing works whether or not the migration has run. Test mode fails closed (503) until it has.

## Decisions

- Test data never enters live tables (`accounts`, `credit_transactions`, `processed_webhooks`, `compat_*`). It is kept apart in its own livemode-tagged tables, which live reporting does not query.
- There is no live mode on the billing-check page. Live operator actions are still on the release hold described in `docs/operator-identity.md`, and live billing keeps working through the existing API.
- The migration lands with the change and does not need to be applied first, because nothing reads it until the test keys are set. Apply it before setting the test keys.
- New tests avoid the `test-auth` feature (CI doesn't enable it) and sign HS256 tokens with `AUTH_COOKIE_SECRET` instead.

## Tests

- Unit tests for test-account selection: key missing, live key in the test slot, non-test prefix, secret equal to the live one, valid.
- An integration test without the feature covers both modes: a live-only deployment (no test routes, `/health` fine), a live deployment with a separate test account (TEST MODE page and header, checkout without a price returns 503, the webhook's signature and livemode guards, a test-signed event refused by the live endpoint), and the sandbox mode.
- PostgreSQL tests check that test events are stored tagged `livemode = false` exactly once and leave every live table untouched, that the readback shows them, and that the database refuses a `livemode = true` row.
- Docs: a new `docs/operator-stripe-modes.md`, plus updates to `operator-billing-check.md`, the migration list in `vercel-rust-preview.md` and the workflow catalog.
