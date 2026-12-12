# Payments API compatibility verification

Reference: `zero-payments-server` at `f3a8008bb075626a5e2bf8c4b5126304a82c8851`. EXP148 verified the source in its workspace. The archive is not part of this repository. A passing Rust unit test alone does not establish parity with the Node HTTP interface.

## Offline checks

Use `cargo test --locked --offline -p z-billing-service --lib` for deterministic component tests and `cargo test --locked --offline -p z-billing-service --test payments_compat` for router tests. These commands do not call a live payment processor. PostgreSQL tests marked ignored must be explicitly run with a disposable local `DATABASE_URL`; never point them at production.

- **Stripe signatures:** HMAC covers the unmodified body; any matching valid v1 signature is accepted during rotation. A missing signature returns HTTP 400 with `{"error":"Missing signature"}`. Invalid signatures return a generic `Webhook Error:` message rather than reflecting the header or body. Tests cover malformed headers, tampering, missing secrets and both boundaries of a five-minute timestamp window. This window limits stale requests; it does not provide durable event deduplication.
- **Autobuy schedule:** The clock uses today's UTC reset plus delay only if strictly in the future. Otherwise it advances by one daily, weekly, or monthly interval. The tests distinguish JavaScript month overflow from clamping, including leap years. These are clock tests, not evidence that the runner charged, fulfilled or refunded a purchase.
- **Native routes:** The `/health` smoke test checks `status: "ok"`; the Rust response retains its existing `service` and `version` fields. The router test verifies `/v1/accounts/me` still requires authentication.

## Internal report configuration

`GET /internal/billing/subscription-payments` requires `X-Internal-Token` matching `PAYMENTS_INTERNAL_TOKEN`. It does not accept a native usage or admin key. It uses `STRIPE_API_KEY` for a read-only event listing. This phase uses unique `compat_customers.stripe_customer_id` mappings in the Rust database; it does not import historical users or infer identity from email. Local tests use Wiremock instead of the Stripe API. Exact validation error parity and the historical data mapping remain open.

## Acceptance criteria for the remaining surface

A feature should be listed as compatible only once its mounted path, identity, request, response and durable effects are checked against the pinned source. In particular:

- A debit under a user token may spend only that user's credits. A repeated per-user reference must not charge again, even across concurrent requests. Return current balance, not the historical balance after that debit.
- Fulfillment must bind a signed paid checkout to a stored quote and make its ledger effect atomic. Test different Stripe event IDs for the same payment, in addition to an identical event redelivery.
- Card and autobuy operations must not expose another customer's records. Owner routes, scheduler credentials, scheduled execution, and external fulfillment are distinct test surfaces.
- Recording an order must not charge or refund anything. Test concurrent updates against the documented status rank; test filter precedence rather than treating filters as an intersection.
- A subscription report page can have no matching payments and still have a continuation cursor. Test with an unfiltered Stripe page whose final event is excluded.

Neither production cutover nor import of historical payments data is part of these checks.

## Working coverage: cards, credits and reports

The four `/api/payment-methods` routes use the payments customer mapping. A missing or foreign card is a 404; a foreign card must never reach Stripe's detach operation. Wiremock covers list, attach, retrieve and detach. A router test uses a signed fixture JWT and a disposable PostgreSQL database to check the empty-user and hidden-card responses.

`/api/credits/tiers`, `/api/credits/checkout-session`, `/api/credits/balance`, and `/api/credits/debit` are separate from `/v1/credits/*`: the former count credit units, not native balance cents. Credit settlement uses the saved quote's amount, currency, customer, and credit units rather than trusting webhook metadata for an award. Unknown quotes and payment mismatches fail without acknowledgment so a premature delivery can be retried. This differs intentionally from the reference's acknowledgment of an unknown checkout. Distinct signed event IDs for the same session grant only once. Debit tests verify user-token ownership despite a conflicting body identity, internal-token requirements, atomic affordability, and current balance on reference replay.

`/internal/billing/top-og-candidates` is mounted with a strict future-period test for cancelled subscriptions. The underlying selection and sorting were verified against `subscription-data.ts`; the verified HTTP adapter returns the date as an ISO timestamp with three fractional digits and a trailing `Z`. No historical records are imported by these migrations. Validation and upstream error envelopes are not uniformly identical to Fastify's.

## Auth, order recovery, and Wilder owner APIs

The compatibility user identity is the signed JWT `id`. A nonempty Authorization token wins over cookies; `X-App-Platform` selects that platform's access-token cookie instead of the default `access_token`. The dedicated internal token takes priority on mixed-auth debit requests; a bad internal token cannot authorize a caller to choose another user's ID. Any cross-origin browser access needs its exact origin in the `CORS_ORIGINS` setting (docs/configuration.md): empty allows none, and `*` is ignored (see [operator-console-live.md](operator-console-live.md#cors_origins)). Untrusted cross-origin cookie mutations are rejected.

`/internal/orders` records outcomes. It never charges, mints, or refunds. The Stripe intent ID is unique; advancing or equal-rank writes can replace provided details but cannot change the original owner, product, amount or wallet. An internal list request must identify a user, wallet or status (in that priority order). The payment-intent recovery path uses Stripe's customer mapping, not a user ID inside metadata.

Mapped subscription events update the ZERO record. An order-tagged payment intent alone does **not** activate a subscription or expose a client secret; those effects require a verified relationship to the subscription, unlike the permissive source behavior. Invoice and subscription deliveries are replay-checked transactionally; native invoice events still use their original handler. No historical import or reconciliation of missed events is implied.

The Wilder owner routes support card and WILD creation, listing, lookup, PATCH, pause, resume, cancellation (including DELETE), and run history. The caller cannot read another user's plan or run history; the public responses omit email and stored payment method IDs. See [Wilder storage and ownership](wilder-autobuy-storage.md). Verified owner behavior is not a claim that the scheduler can charge, fulfill, or refund. No scheduler is started on boot.
