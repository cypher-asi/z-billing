# Operator billing checks

Use **separate billing service instances** for the two tiers, with isolated databases, Stripe modes, keys, Prices, Portal configuration and webhook signing secrets. The staging gate is not a switch to real money. The live workflow is separately enabled; its implementation is not evidence of deployment or a completed payment.

## Test tier: hosted subscription

`/operator/billing-check` tests the hosted **subscription** flow, not a one-off credit purchase. It is an opt-in page on the billing service, not a public signup flow. Installing it does not enable it. No schema or global `FRONTEND_URL` change is needed.

## Before enabling in staging

- Use an isolated staging deployment/database and a disposable, pre-existing native UUID account under the operator's exclusive control. Use deployment access protection as a second gate. Do not select a customer or shared account. Confirm no existing subscription, real payment methods, auto-refill or unrelated activity. Verify test webhook delivery to `/webhooks/stripe`, a matching signing secret and configured test Customer Portal in the same Stripe account. No live keys or payment methods.
- Verify zero sign in issues a native-valid JWT for that UUID, delivered to the configured HTTPS host/path as a Secure, HttpOnly `access_token` cookie on top-level navigation and Stripe return (e.g. SameSite=Lax). This page does not mint credentials, offer a token paste box, or implement zero sign in. If the deployment cannot provide that session, stop. Do not deploy the `test-auth` build feature. Use an explicit trusted CORS allowlist, not `*`.
- The service must already have a test Stripe secret key (`sk_test_…`) and `STRIPE_PRICE_PRO` pointing to the intended active USD 20.00 licensed monthly Pro Price. Check product identity, taxes and Portal plan options in the test dashboard. The page checks Price terms on display and again on submit; the hosted review is authoritative. Do not switch a shared live service to test keys to enable this page.
- Set `BILLING_CHECK_ACCOUNT_ID` to that UUID and `BILLING_CHECK_ORIGIN` to the canonical operator-facing HTTPS origin, with no trailing slash, credentials, query or path. Only then set `BILLING_CHECK_ENABLED=true` and restart/redeploy. Checkout success, cancellation and Portal all return to this origin's `/operator/billing-check`; client-supplied return URLs and account IDs are not accepted. Restrict any deployment aliases at the edge.

## Staging acceptance sequence (not run by the fixture suite)

1. With the gate off, verify the page and its POST routes are absent. When enabled, verify anonymous and non-designated users cannot see the page or create sessions. Verify all responses are private to the request (`no-store`).
2. Use zero sign in as the disposable user, open the page and take a native readback baseline. Record the UUID, plan, balance in cents and recent transaction rows. The balance handler can post due daily/monthly grants; opening the page alone does not request the balance. Native reads are sequential, not an atomic snapshot.
3. Confirm **TEST MODE**, account, **USD $20 every month until cancelled** and Stripe's hosted terms before continuing. First cancel Checkout: returning must show the operator page, not a success assertion. Only after separate authorization for a staging exercise, repeat with Stripe test payment details. Do not retry checkout merely because readback is delayed.
4. Return and run readback again after webhook processing. Compare the same UUID's plan, balance and newest native ledger entries (up to 10) to the baseline. Open Portal, verify the test customer/subscription, cancel the disposable subscription as appropriate, and use Portal's return link. Check native plan again after delivery; end-of-period cancellation need not immediately remove entitlement.
5. A working round trip proves navigation; session creation or a return URL does **not** prove settlement. A matching plan and ledger delta show what the billing service currently records, not that a specific invoice was paid, that every webhook arrived, or that funds moved. For attribution, separately correlate the test customer/subscription, invoice status, signed event deliveries, and ledger timestamps/types. If they disagree, retain sanitized evidence and investigate; don't grant credits manually. Never capture cookies, keys, or hosted session URLs in evidence.

## Test rollout and rollback

Keep off on `zpay.zero.tech` until staging acceptance, identity/cookie scoping, HTTPS routing, Stripe-mode isolation, webhook processing and cleanup have been reviewed. A live-mode deployment cannot enable these routes; production charging is outside this check. Disable the flag and redeploy after the window, confirm the routes are gone and clean up the test subscription in Stripe. Disabling the page does not cancel subscriptions or revoke already-issued hosted sessions.

## Live tier: supervised real-money acceptance

`/operator/live-billing` is reserved for two fixed hosted Checkout actions: a **USD $5 one-time credit purchase** and **Pro at USD $20 per month until cancelled**. Neither action is automatic. Do not run live acceptance in CI, on a schedule, or as a deploy smoke test. The supervised run described below has not been performed.

### Server and proxy gates

| Server environment | Required live setting |
|---|---|
| `BILLING_LIVE_ENABLED` | `true` for the approved run and its cleanup; otherwise leave off |
| `BILLING_LIVE_ACCOUNT_ID` | UUID of the holder's pre-existing native billing account |
| `BILLING_LIVE_HOLDER_ID` | Verified zOS subject of the designated holder. If it is not the native account ID, require an existing `compat_customers` link from that subject to the same live Stripe customer as the native account. |
| `BILLING_LIVE_ORIGIN` | Canonical operator-facing HTTPS origin, without path, trailing slash, credentials, query or fragment |
| `BILLING_LIVE_OPERATOR_ID` | Exact identity authenticated by the trusted proxy |
| `BILLING_LIVE_PROXY_SECRET` | Random secret of at least 32 characters, shared only by proxy and service |
| `BILLING_LIVE_RUN_ID` | Fresh UUID for this supervised run; never reuse it |
| `BILLING_LIVE_UNTIL` | Fixed RFC3339 creation deadline, in the future and no more than 24 hours from run enablement |
| `BILLING_LIVE_PORTAL_CONFIG` | ID of the live Stripe Customer Portal configuration restricted to period-end cancellation only |

Checkout sessions expire no later than `BILLING_LIVE_UNTIL` or the end of the UTC day. New sessions require at least 31 minutes remaining. Status and cleanup, including hosted period-end cancellation, remain available with both operator and holder authentication until the live gate is disabled or 24 hours after the deadline, whichever comes first. Do not extend the deadline or reuse the run ID; any later purchase exercise requires fresh authorization, a new UUID and a new deadline.

Restrict ingress to the trusted operator-authenticating proxy. It must strip all externally supplied `X-Billing-Operator` and `X-Billing-Proxy-Secret` headers, then inject both headers on each authorized request. Require the exact configured operator and secret **and** the holder's `access_token` cookie from zero sign in, whose verified zOS `id` matches `BILLING_LIVE_HOLDER_ID`. Neither operator authentication nor zero sign in is sufficient alone. Fail closed on missing or mismatched settings or credentials, including on POST. Never put the secret in the browser or evidence.

### Live acceptance and closeout

1. Before opening the window, confirm the holder already maps uniquely to their existing Stripe **live** customer in the intended account. Stop on a missing, conflicting or duplicate mapping; do not provision another customer or match by email. Verify the live Price, hosted cancellation in the live Customer Portal, and provider delivery to `/webhooks/stripe` with the matching live signing secret. Record baseline balance, ledger, plan and provider subscription state; stop on an existing subscription or uncontrolled auto-refill.
2. Agree with the holder and supervisor on the window, actions, spending cap and who will cancel before renewal. Both purchases total USD $25 initially at the stated prices; renewal is another USD $20 each month. Opening the window is not consent to pay. Obtain explicit authorization for each amount and, for Pro, the recurring terms **before starting that checkout**. At the hosted review, the holder must check the customer, total and recurrence against that approval before manually confirming. Stop on any discrepancy or insufficient budget. A page load, return, or readback must never initiate a charge.
3. Reconcile each action before moving on. Capture sanitized receipt or paid invoice references, amounts and timestamps under the run UUID. Correlate the provider payment and signed webhook delivery with durable readback for the same holder: the one-time credit and corresponding ledger entry exactly once, or the paid subscription, Pro entitlement and applicable ledger effects. A Checkout redirect, created session or fixture result proves neither payment nor fulfillment. If evidence is delayed or disagrees, investigate without submitting another payment.
4. Use the hosted Portal to cancel before the next billing date unless a renewal was separately budgeted and explicitly authorized in advance. Keep the cancellation confirmation and effective date; verify renewal is disabled in Stripe and reconcile native state after the webhook (Pro may continue through period end). Record any authorized renewal separately against its paid invoice. Disable the live gate, redeploy and confirm the live routes are inaccessible. Disabling access does not cancel the subscription, refund a payment or reverse posted credits. Retain sanitized receipts and before/after evidence, not cookies, secrets, payment details or hosted session URLs. Mark unobserved effects as unverified.
