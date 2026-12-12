# Live and Stripe test mode in the operator console

zpay has one live Stripe account. It can also have an optional, separate
Stripe **test** account that the operator console uses for test runs. This page
explains how the two are kept apart and how to turn test mode on.

## Decisions

- **Live mode is the default and is unchanged.** Live billing (`/v1/*`,
  `/api/subscriptions/*`, the compatibility routes and `/webhooks/stripe`) uses
  `STRIPE_API_KEY` and `STRIPE_WEBHOOK_SECRET` exactly as before. Test mode adds
  nothing to those paths, and no live handler reads the test account.
- **Test mode uses its own keys, webhook secret and products.**
  `STRIPE_TEST_API_KEY` and `STRIPE_TEST_WEBHOOK_SECRET` are separate from the
  live ones, and the Pro price is looked up among the test account's own
  products, the same way as live (configuration.md, "Stripe plans"). If `STRIPE_TEST_API_KEY` isn't set, test mode
  doesn't appear: no test route is mounted and nothing else changes. A key that
  isn't a test-mode key (`sk_test_` or `rk_test_`), or a test webhook secret equal
  to the live one, turns test mode off and logs which variable is wrong, never
  its value.
- **The mode is always shown.** Every response from the console's billing-check
  surface carries the header `x-zpay-stripe-mode: test` and opens with a
  "Mode: TEST" banner that names the test account in use. The page has no live
  mode. The live console API (`/operator/api/workflows` and
  `/operator/api/actions/:id`, [operator-console-live.md](operator-console-live.md))
  answers with `x-zpay-stripe-mode: live` and the console shows "Mode: LIVE",
  so a test action can't be mistaken for a live one, or the reverse.
- **Live console actions never use the test account.** They require
  `STRIPE_API_KEY` to be a live-mode key (`sk_live_`/`rk_live_`) and refuse
  with 503 otherwise, even when a test account is configured. Every Stripe
  object they accept must say `livemode: true`. A sandbox deployment (test key
  in `STRIPE_API_KEY`) therefore has no live actions.
- **One rule for who is an operator.** The test-mode page and the live console
  both use the `Operator` check: a zero sign in session whose identity is in
  `OPERATOR_IDENTITY_IDS` ([operator-identity.md](operator-identity.md)).
  `AUTH_COOKIE_SECRET` (zOS HS256) sessions and `BILLING_CHECK_ACCOUNT_ID` no
  longer open the page. The page acts on the operator's own account.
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
| Pro price | Default price of the live product tagged `zpay_plan=pro` | Default price of the test account's product tagged `zpay_plan=pro` (checked at Stripe: active, `livemode: false`, USD 20.00 monthly) |
| Data | live billing tables | `stripe_test_events`, `stripe_test_customers` (`livemode = false`) |
| Console surface | `/operator/api/workflows`, `/operator/api/actions/:id`, labelled Mode: LIVE | `/operator/billing-check`, labelled Mode: TEST |
| Who may use it | `Operator` check | `Operator` check |

- `POST /webhooks/stripe/test` is mounted only when both the test key and the
  test webhook secret are set. It checks the signature with the test secret and
  accepts only events whose `livemode` is exactly `false`; anything else gets
  400. It stores each event once, by event id. When an event names a customer
  and a holder (`client_reference_id` or `metadata.user_id`), it records that
  test customer for the holder. It returns 503 without PostgreSQL, so Stripe
  retries the delivery.
- A test event sent to the live `/webhooks/stripe` fails its signature check,
  because the secrets differ, so test events can't reach live billing.
- With the separate test account, `/operator/billing-check` (mounted by
  `BILLING_CHECK_ENABLED` and `BILLING_CHECK_ORIGIN`, opened only by the
  `Operator` check) uses only the test client:
  - **Checkout** uses the test account's Pro price and the holder's test customer.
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
3. In the test account, give the Pro product (USD 20.00 monthly default
   price) the metadata `zpay_plan` = `pro`. No price id is copied anywhere.
4. Set the two secrets in Vercel (Production):
   - `STRIPE_TEST_API_KEY`
   - `STRIPE_TEST_WEBHOOK_SECRET`
5. In `PRODUCTION` in `crates/z-billing-service/src/settings.rs`
   ([configuration.md](configuration.md)), set:
   - to show the page: `billing_check_origin` (`BILLING_CHECK_ENABLED` and
     `BILLING_CHECK_ORIGIN`), plus working zero sign in settings and the
     operator in `operator_identity_ids` ([operator-identity.md](operator-identity.md)).

   Ship it (or redeploy after changing only the secrets). To turn test mode
   off, remove `STRIPE_TEST_API_KEY`.

## Tests

- `cargo test -p z-billing-service --lib state::tests`: selecting the test
  account (missing, live key in the test slot, shared webhook secret, valid).
- `cargo test --workspace --test stripe_test_mode`, no database, covering:
  - live only: no test routes, `/health` and `/webhooks/stripe` unchanged
  - misconfigured test keys
  - live plus test account: TEST MODE banner and header, the operator check
    (401 without a session, 403 for a non-operator, an `AUTH_COOKIE_SECRET`
    token refused), checkout refused
    without a test price, the test webhook's signature and livemode guards,
    and a test-signed event refused by the live endpoint
  - test key without a webhook secret
  - the sandbox deployment
- `scripts/test-postgres.py` (PostgreSQL), which runs
  `stripe_test_mode_postgres`: test events are stored once with
  `livemode = false`, every live table is unchanged, the readback shows only
  test records, and the database refuses live-mode rows.
- `cargo test -p z-billing-service --test operator_console`: live console
  actions refuse test keys and the test account (503, no Stripe request), and
  refuse test-mode sessions, customers and prices from Stripe.
