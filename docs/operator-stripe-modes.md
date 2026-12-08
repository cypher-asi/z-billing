# Live and Stripe test mode in the operator console

zpay has one live Stripe account. It can also have an optional, separate
Stripe **test** account that the operator console uses for test runs. This page
explains how the two are kept apart and how to turn test mode on.

## Decisions

- **Live mode is the default and is unchanged.** Live billing (`/v1/*`,
  `/api/subscriptions/*`, the compatibility routes and `/webhooks/stripe`) uses
  `STRIPE_API_KEY` and `STRIPE_WEBHOOK_SECRET` exactly as before. Test mode adds
  nothing to those paths, and no live handler reads the test account.
- **Test mode uses its own keys, webhook secret and price.**
  `STRIPE_TEST_API_KEY`, `STRIPE_TEST_WEBHOOK_SECRET` and `STRIPE_TEST_PRICE_PRO`
  are separate from the live ones. If `STRIPE_TEST_API_KEY` isn't set, test mode
  doesn't appear: no test route is mounted and nothing else changes. A key that
  isn't a test-mode key (`sk_test_` or `rk_test_`), or a test webhook secret equal
  to the live one, turns test mode off and logs which variable is wrong, never
  its value.
- **The mode is always shown.** Every response from the console's billing-check
  surface carries the header `x-zpay-stripe-mode: test` and opens with a
  "Mode: TEST" banner that names the test account in use. The page has no live
  mode. Live operator actions are on the release hold in
  [operator-identity.md](operator-identity.md) and
  [operator-billing-check.md](operator-billing-check.md), so a test action can't
  be mistaken for a live one, or the reverse. The React console shell makes no
  Stripe calls.
- **Test-mode data is kept apart from live data.** Records from the test account
  go only to `stripe_test_events` and `stripe_test_customers`. Both are tagged
  with Stripe's `livemode`, and the database refuses any row where it isn't
  false. Test mode never writes `accounts`, `credit_transactions`,
  `processed_webhooks` or any `compat_*` table, and no live handler or report
  reads the test tables. A test record therefore never counts as a real charge
  and never shows up in live reporting.

## How it works

| | Live (default) | Test (optional) |
|---|---|---|
| Stripe key | `STRIPE_API_KEY` | `STRIPE_TEST_API_KEY` (`sk_test_`/`rk_test_` only) |
| Webhook endpoint | `POST /webhooks/stripe` | `POST /webhooks/stripe/test` |
| Webhook secret | `STRIPE_WEBHOOK_SECRET` | `STRIPE_TEST_WEBHOOK_SECRET` (must differ) |
| Pro price | `STRIPE_PRICE_PRO` | `STRIPE_TEST_PRICE_PRO` (checked at Stripe: active, `livemode: false`, USD 20.00 monthly) |
| Data | live billing tables | `stripe_test_events`, `stripe_test_customers` (`livemode = false`) |
| Console surface | none (release hold) | `/operator/billing-check`, labelled Mode: TEST |

- `POST /webhooks/stripe/test` is mounted only when both the test key and the
  test webhook secret are set. It checks the signature with the test secret and
  accepts only events whose `livemode` is exactly `false`; anything else gets
  400. It stores each event once, by event id. When an event names a customer
  and a holder (`client_reference_id` or `metadata.user_id`), it records that
  test customer for the holder. It returns 503 without PostgreSQL, so Stripe
  retries the delivery.
- A test event sent to the live `/webhooks/stripe` fails its signature check,
  because the secrets differ, so test events can't reach live billing.
- With the separate test account, `/operator/billing-check` (still gated by
  `BILLING_CHECK_ENABLED`, `BILLING_CHECK_ACCOUNT_ID` and
  `BILLING_CHECK_ORIGIN`) uses only the test client:
  - **Checkout** uses `STRIPE_TEST_PRICE_PRO` and the holder's test customer.
  - **Portal** opens for that test customer.
  - **Readback** lists only test-mode records.
  - It never reads or changes the holder's native account, live Stripe
    customer or balance.
- A sandbox deployment whose own `STRIPE_API_KEY` is `sk_test_` and that has no
  separate test key keeps the earlier behaviour: the whole deployment is test
  mode. The page says so in its banner.

## Turning test mode on

1. Apply migration `crates/z-billing-store/migrations/0017_stripe_test_mode.sql`
   to the database (`sqlx migrate run --source crates/z-billing-store/migrations`).
   It only creates the two test tables. Live billing doesn't need it.
2. In the Stripe **test** dashboard, add a webhook endpoint for
   `https://<host>/webhooks/stripe/test` and create the USD 20.00 monthly Pro
   price. Configure the test Customer Portal.
3. Set these in Vercel (Production):
   - `STRIPE_TEST_API_KEY`
   - `STRIPE_TEST_WEBHOOK_SECRET`
   - `STRIPE_TEST_PRICE_PRO`
   - to show the page: `BILLING_CHECK_ENABLED`, `BILLING_CHECK_ACCOUNT_ID` and
     `BILLING_CHECK_ORIGIN`, plus a working zero sign in session
     (`AUTH_COOKIE_SECRET` or the JWKS settings).

   Redeploy. To turn test mode off, remove `STRIPE_TEST_API_KEY`.

## Tests

- `cargo test -p z-billing-service --lib state::tests`: selecting the test
  account (missing, live key in the test slot, shared webhook secret, valid).
- `cargo test --workspace --test stripe_test_mode`, no database, covering:
  - live only: no test routes, `/health` and `/webhooks/stripe` unchanged
  - misconfigured test keys
  - live plus test account: TEST MODE banner and header, checkout refused
    without a test price, the test webhook's signature and livemode guards,
    and a test-signed event refused by the live endpoint
  - test key without a webhook secret
  - the sandbox deployment
- `scripts/test-postgres.py` (PostgreSQL), which runs
  `stripe_test_mode_postgres`: test events are stored once with
  `livemode = false`, every live table is unchanged, the readback shows only
  test records, and the database refuses live-mode rows.
