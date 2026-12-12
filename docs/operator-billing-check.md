# Operator billing checks

Use **separate billing service instances** for the two tiers, with isolated databases, Stripe modes, keys, Prices, Portal configuration and webhook signing secrets. The staging gate is not a switch to real money. Live operator billing is the live console API, described in [operator-console-live.md](operator-console-live.md). Both tiers admit only operators: a zero sign in session whose identity is in `OPERATOR_IDENTITY_IDS` ([operator-identity.md](operator-identity.md)).

## Test tier: hosted subscription

`/operator/billing-check` tests the hosted **subscription** flow, not a one-off credit purchase. It is always Stripe test mode. On a live deployment it runs only on the optional separate Stripe test account (`STRIPE_TEST_API_KEY`), and its records stay out of live billing; see [operator-stripe-modes.md](operator-stripe-modes.md). Otherwise it needs a sandbox deployment whose own key is `sk_test_`, as described below. It is an opt-in page on the billing service, not a public signup flow. Installing it does not enable it. No schema or global `FRONTEND_URL` change is needed.

## Before enabling in staging

- Use an isolated staging deployment/database and a pre-existing native account whose UUID is the operator's zero sign in identity. Use deployment access protection as a second gate. Do not select a customer or shared account. Confirm no existing subscription, real payment methods, auto-refill or unrelated activity. Verify test webhook delivery to `/webhooks/stripe`, a matching signing secret and configured test Customer Portal in the same Stripe account. No live keys or payment methods.
- Verify zero sign in issues a native-valid JWT for that UUID, delivered to the configured HTTPS host/path as a Secure, HttpOnly `access_token` cookie on top-level navigation and Stripe return (e.g. SameSite=Lax). This page does not mint credentials, offer a token paste box, or implement zero sign in. If the deployment cannot provide that session, stop. Do not deploy the `test-auth` build feature. Use an explicit trusted CORS allowlist, not `*`.
- The service must already have a test Stripe secret key (`sk_test_…`) and, in that test account, the Pro product tagged with the metadata `zpay_plan=pro` whose default price is the intended active USD 20.00 licensed monthly Pro Price (see [configuration.md](configuration.md#stripe-plans)). Check product identity, taxes and Portal plan options in the test dashboard. The page checks Price terms on display and again on submit; the hosted review is authoritative. Do not switch a shared live service to test keys to enable this page.
- Add the operator's zero sign in identity to `OPERATOR_IDENTITY_IDS` (the page acts on the account whose user ID is that identity; `BILLING_CHECK_ACCOUNT_ID` is no longer read) and set `billing_check_origin` (formerly `BILLING_CHECK_ENABLED` + `BILLING_CHECK_ORIGIN`) in the settings that deployment's build uses (`crates/z-billing-service/src/settings.rs`, see [configuration.md](configuration.md)) to the canonical operator-facing HTTPS origin, with no trailing slash, credentials, query or path, then ship it. Production keeps it `None`. Checkout success, cancellation and Portal all return to this origin's `/operator/billing-check`; client-supplied return URLs and account IDs are not accepted. Restrict any deployment aliases at the edge.

## Staging acceptance sequence (not run by the fixture suite)

1. With the gate off, verify the page and its POST routes are absent. When enabled, verify anonymous callers get 401 and signed-in non-operators get 403, so neither can see the page or create sessions. Verify all responses are private to the request (`no-store`).
2. Use zero sign in as the operator, open the page and take a native readback baseline. Record the UUID, plan, balance in cents and recent transaction rows. The balance handler can post due daily/monthly grants; opening the page alone does not request the balance. Native reads are sequential, not an atomic snapshot.
3. Confirm **TEST MODE**, account, **USD $20 every month until cancelled** and Stripe's hosted terms before continuing. First cancel Checkout: returning must show the operator page, not a success assertion. Only after separate authorization for a staging exercise, repeat with Stripe test payment details. Do not retry checkout merely because readback is delayed.
4. Return and run readback again after webhook processing. Compare the same UUID's plan, balance and newest native ledger entries (up to 10) to the baseline. Open Portal, verify the test customer/subscription, cancel the disposable subscription as appropriate, and use Portal's return link. Check native plan again after delivery; end-of-period cancellation need not immediately remove entitlement.
5. A working round trip proves navigation; session creation or a return URL does **not** prove settlement. A matching plan and ledger delta show what the billing service currently records, not that a specific invoice was paid, that every webhook arrived, or that funds moved. For attribution, separately correlate the test customer/subscription, invoice status, signed event deliveries, and ledger timestamps/types. If they disagree, retain sanitized evidence and investigate; don't grant credits manually. Never capture cookies, keys, or hosted session URLs in evidence.

## Sandbox form release check (mandatory)

Run both before releasing any change to the sandbox page, its headers or its POST guard, and record only what you observe:

```sh
cargo test --locked --offline -p z-billing-service --features test-auth --test operator_check
timeout -k 5s 330s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_sandbox_browser.py
```

Sandbox responses send `Referrer-Policy: same-origin`. Under `no-referrer`, Chromium sends `Origin: null` on the page's native form POSTs, and the exact-origin guard (correctly) rejects them with 403. `same-origin` sends the origin and referrer on same-origin requests only and no referrer to Stripe or any other origin. The guard requires exactly one `Origin` header equal to the configured origin: missing, `null`, foreign and repeated origins are 403. The Chromium check serves the real rendered page and headers on loopback only, clicks Checkout, Portal and readback, and expects the exact loopback origin and a fixture 200; a `no-referrer` control must send `null` and get 403. A fixture 200 is not Stripe or provider success and proves no payment. Live billing stays disabled (its prototype keeps `no-referrer`).

## Test rollout and rollback

Keep off on `zpay.zero.tech` until staging acceptance, identity/cookie scoping, HTTPS routing, Stripe-mode isolation, webhook processing and cleanup have been reviewed. A live-mode deployment cannot enable these routes; production charging is outside this check. Disable the flag and redeploy after the window, confirm the routes are gone and clean up the test subscription in Stripe. Disabling the page does not cancel subscriptions or revoke already-issued hosted sessions.

## Live tier: the live operator console

The supervised `/operator/live-billing` prototype (test-only, gated by a proxy secret and `BILLING_LIVE_*` settings) has been removed. Live billing actions now run through the console's live API, `GET /operator/api/workflows` and `POST /operator/api/actions/:id`, gated by the same operator check as everything else. They offer the same two fixed hosted Checkout actions, a **USD $5 one-time credit purchase** and **Pro at USD $20 per month until cancelled**, plus the live Customer Portal, for the operator's own account. See [operator-console-live.md](operator-console-live.md) for the routes, the settings each action needs and the decisions behind them.

The acceptance practice still applies to any real-money run:

1. Agree on the actions and spending cap first. Opening a Checkout page is not consent to pay; the payer confirms the total and recurrence on Stripe.
2. Reconcile each action before the next one: a Checkout redirect proves nothing. Correlate the Stripe payment and the signed webhook delivery with the console readbacks (`live-account`, `live-transactions`). If evidence is delayed or disagrees, investigate without paying again.
3. Cancel Pro in the Customer Portal before the next billing date unless a renewal was budgeted. Removing an operator from `OPERATOR_IDENTITY_IDS` does not cancel a subscription, refund a payment or reverse posted credits.
4. Keep sanitized receipt references, not cookies, tokens, secrets or hosted session URLs.
