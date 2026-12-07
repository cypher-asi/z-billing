# Payments API compatibility verification

Reference: `zero-payments-server` at `f3a8008bb075626a5e2bf8c4b5126304a82c8851`. EXP148 verified the source in its workspace. The archive is not part of this repository. A passing Rust unit test alone does not establish parity with the Node HTTP interface.

## Offline checks

Use `cargo test --locked --offline -p z-billing-service --lib` for deterministic component tests and `cargo test --locked --offline -p z-billing-service --test payments_compat` for router tests. These commands do not call a live payment processor. PostgreSQL tests marked ignored must be explicitly run with a disposable local `DATABASE_URL`; never point them at production.

- **Stripe signatures:** HMAC covers the unmodified body; any matching valid v1 signature is accepted during rotation. A missing signature returns HTTP 400 with `{"error":"Missing signature"}`. Invalid signatures return a generic `Webhook Error:` message rather than reflecting the header or body. Tests cover malformed headers, tampering, missing secrets and both boundaries of a five-minute timestamp window. This window limits stale requests; it does not provide durable event deduplication.
- **Autobuy schedule:** The clock uses today's UTC reset plus delay only if strictly in the future. Otherwise it advances by one daily, weekly, or monthly interval. The tests distinguish JavaScript month overflow from clamping, including leap years. These are clock tests, not evidence that the runner charged, fulfilled or refunded a purchase.
- **Native routes:** The `/health` smoke test checks `status: "ok"`; the Rust response retains its existing `service` and `version` fields. The router test verifies `/v1/accounts/me` still requires authentication.

## Internal report configuration

`GET /internal/billing/subscription-payments` requires `X-Internal-Token` matching `PAYMENTS_INTERNAL_TOKEN`. It does not accept a native usage or admin key. It uses `STRIPE_API_KEY` for a read-only event listing. This phase maps only unambiguous `accounts.stripe_customer_id` values in the Rust database; it does not import historical users or infer identity from email. Local tests use Wiremock instead of the Stripe API. Exact validation error parity and the historical data mapping remain open.

## Acceptance criteria for the remaining surface

A feature should be listed as compatible only once its mounted path, identity, request, response and durable effects are checked against the pinned source. In particular:

- A debit under a user token may spend only that user's credits. A repeated per-user reference must not charge again, even across concurrent requests. Return current balance, not the historical balance after that debit.
- Fulfillment must bind a signed paid checkout to a stored quote and make its ledger effect atomic. Test different Stripe event IDs for the same payment, in addition to an identical event redelivery.
- Card and autobuy operations must not expose another customer's records. Owner routes, scheduler credentials, scheduled execution, and external fulfillment are distinct test surfaces.
- Recording an order must not charge or refund anything. Test concurrent updates against the documented status rank; test filter precedence rather than treating filters as an intersection.
- A subscription report page can have no matching payments and still have a continuation cursor. Test with an unfiltered Stripe page whose final event is excluded.

Neither production cutover nor import of historical payments data is part of these checks.
