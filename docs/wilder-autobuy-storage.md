# Wilder owner routes: scheduler handoff

Route reference: `src/routes/wilder-packs-autobuy.ts`, SHA-256 `77b12d2833b6c78eeffd649e0fae17f5ca805d837bd4e0c47ada889fabb408ed`. The owner routes do not execute purchases or start a scheduler.

`crates/z-billing-store/migrations/0012_wilder_autobuys.sql` defines both tables. Use `wilder_packs_autobuys.id` (UUID) for an autobuy and `zero_user_id` (non-null text) for its owner. A WILD-only owner gets a billing identity without creating a Stripe customer. WILD rows carry `packs_per_period`; card rows carry `email`, `stripe_customer_id`, `payment_method_id` and `budget_usd_cents`. Never infer the payment type from a zero budget in the HTTP response.

Select due work by **both** `status = 'active'` and `next_run_at <= now()`. Owner mutations lock the parent row, so a worker should lock and recheck the current status and due time before claiming work. Paused and cancelled rows retain timestamps but are never due. The partial unique index covers active and paused rows only. A failed row can therefore coexist with another active plan; resuming it cannot displace that plan.

`next_run_at`, `last_run_at`, `paused_at`, `cancelled_at`, `created_at` and `updated_at` are PostgreSQL `timestamptz`. New and resumed schedules use `autobuy_clock::first_run` with `WILDER_PACKS_DAILY_RESET_HOUR_UTC` (0–23, default 0) and `WILDER_PACKS_AUTOBUY_DELAY_MINUTES` (0–59, default 1). Resume clears `consecutive_failures` and `retry_count`. Advance recurring work from its scheduled instant with `autobuy_clock::advance`.

Write history to `wilder_packs_autobuy_runs` using `autobuy_id` as the foreign key. A run has a UUID `id`, `status`, decimal price text `wild_price_usd`, integer `packs_requested` / `packs_purchased`, `amount_charged_cents`, `stripe_payment_intent_id`, `blockchain_tx_hash`, `error_code`, `error_message` and `created_at`. Unavailable details are SQL NULL. History orders by `created_at DESC, id DESC`; it is not truncated in storage. Commit local run results and parent counters (`total_packs_purchased`, `total_usd_spent_cents`) atomically. A history row alone is not an idempotency guarantee for external charges or fulfillment.

Fixture tests (set `DATABASE_URL` to the disposable PostgreSQL instance):

```sh
cargo test --locked --offline -p z-billing-service --lib compat::wilder_autobuys -- --ignored
```

## Explicit worker execution

`POST /internal/wilder-packs/run-scheduler` requires the dedicated payments internal token and an explicit `WILDER_PACKS_SCHEDULER_ENABLED=true`. No timer starts when the service boots. Keep the flag off in environments that must not contact a payment provider. The worker claims at most 50 due plans, advances their schedules and processes at most five at once. `succeeded` counts workers that recorded an outcome, not only delivered purchases.

Each occurrence has a durable unique key based on the plan UUID and the advanced UTC timestamp. A restart does not automatically retry unfinished external effects. On ambiguous charge, mint or refund results, reconcile the Stripe intent and provider fulfillment record before releasing a claim. A refund request alone is not proof that the customer was refunded. Unlike the reference, the worker does not blindly submit a refund after a lost fulfillment response: minting may already have succeeded. These safeguards cannot make an external HTTP service transactional.

The local tests use Wiremock for every provider call and a disposable PostgreSQL instance; they do not prove processor acceptance of live credentials, refunds, or blockchain delivery. Run `cargo test --locked --offline -p z-billing-service --lib compat::scheduler -- --include-ignored` with the disposable `DATABASE_URL` set.

`GET /internal/wilder-packs/scheduler-status` returns the reference constant `{"status":"ok","schedulerEnabled":true}` after internal authentication. It is not a readiness check; it remains constant even when execution is disabled. A completed POST returns `success:true` alongside `processed`, `succeeded`, `failed`, and `skipped`, not around them. Only a successful purchase moves `lastRunAt`; a skip resets retry count, and a hard failure increments the failure count and marks an active plan failed. New recurring claims advance one full calendar period *before* applying the UTC reset hour and minute, even when today's reset lies in the future.
