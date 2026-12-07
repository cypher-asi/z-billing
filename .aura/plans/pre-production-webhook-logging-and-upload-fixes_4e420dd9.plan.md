---
name: Pre-production webhook, logging and upload fixes
overview: Land three separate merge-queue changes before the Vercel production deploy. First, a .vercelignore keeps secrets and build output out of source uploads. Second, the billing function sets up a log subscriber. Third, native Stripe webhooks claim an event and apply its effects in one PostgreSQL transaction, so invoice.paid credits are granted exactly once.
created_at: 2026-12-07T20:01:07Z
author: 004d1d470af16ac0c7f104883173f07ced855fcd932c6ec4c9c77047c42399b2
machine: local
todos:
- id: vercelignore
  content: Add allowlist .vercelignore, verify with git check-ignore, ship on its own branch
  status: completed
- id: logging
  content: Initialize logging and ship
  status: completed
- id: local-pg
  content: Start disposable local PostgreSQL cluster
  status: completed
- id: store-conn
  content: Extract connection-level operations and delegate PgStore
  status: completed
  assignee: implement
- id: ledger
  content: Create transaction ledger and after-commit notices
  status: completed
- id: handlers
  content: Route Stripe webhook through transaction and deferred notices
  status: completed
- id: tests
  content: Add rollback and concurrent native webhook integration tests plus store test
  status: completed
- id: verify-ship
  content: Verify and ship webhook change
  status: completed
- id: report
  content: Collect merge SHAs and report to COO9
  status: completed
---

# Pre-production webhook, logging and upload fixes

Land three separate merge-queue changes before the Vercel production deploy. First, a .vercelignore keeps secrets and build output out of source uploads. Second, the billing function sets up a log subscriber. Third, native Stripe webhooks claim an event and apply its effects in one PostgreSQL transaction, so invoice.paid credits are granted exactly once.

## Todos

- [x] Add allowlist .vercelignore, verify with git check-ignore, ship on its own branch
- [x] Initialize logging and ship
- [x] Start disposable local PostgreSQL cluster
- [x] Extract connection-level operations and delegate PgStore (@implement)
- [x] Create transaction ledger and after-commit notices
- [x] Route Stripe webhook through transaction and deferred notices
- [x] Add rollback and concurrent native webhook integration tests plus store test
- [x] Verify and ship webhook change
- [x] Collect merge SHAs and report to COO9

<!-- end of generated header: edit below -->

## Context

zpay goes straight to Vercel production, and REV83 found three gaps in main (0ef015e). Each fix ships as its own branch through the merge queue, smallest first. Nothing is deployed. No Vercel project, Stripe account or database is touched. `.github/workflows/` belongs to ENG87 and stays as it is. The `.cargo/config.toml` `[build]` table and `"."` in `default-members` stay too.

**Database safety.** The inherited `DATABASE_URL` points at a remote PlanetScale Postgres (`aws-us-east-1-2.pg.psdb.cloud`), which may be the live production database. `#[sqlx::test]` creates and drops databases on whatever server `DATABASE_URL` names. Every test command and binary run will therefore use `env -i HOME="$HOME" PATH="$PATH" DATABASE_URL=<local>` against a throwaway cluster:

```sh
PGTMP=$(mktemp -d); initdb -D "$PGTMP/data" -U fixture --auth-local=trust --auth-host=reject
mkdir "$PGTMP/sock"; pg_ctl -D "$PGTMP/data" -o "-k $PGTMP/sock -h '' -p 5432" -l "$PGTMP/log" start
LOCAL_DB="postgresql://fixture@localhost/postgres?host=$PGTMP/sock&sslmode=disable"
```

Ignored tests run only for the named targets (`payments_compat`, the new webhook test and the store test). The ignored tests in `live_api`, `stripe_integration` and `lago_integration` reach external services and must not run.

## Fix 1: .vercelignore (branch `vercelignore`)

When the CLI uploads source for a remote build, it applies its built-in defaults plus `.vercelignore`, using gitignore rules. Those defaults skip `.env.local` but not `.env`, `.secrets/` or `target/`. Prebuilt deploys upload only `.vercel/output` and ignore this file, so they are unaffected.

The new root `.vercelignore` is an allowlist. It drops everything at the top level, then re-includes only what the `@vercel/rust` build needs. After that it excludes `.secrets`, `.env*` and `target` at any depth.

```gitignore
/*
!/api
!/crates
!/.cargo
!/Cargo.toml
!/Cargo.lock
!/vercel.json
!/vercel-static
target
.secrets
.env*
```

To check it, run `git ls-files` with `--exclude-from=.vercelignore` and confirm that `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`, `api/billing.rs`, all of `crates/**`, `vercel.json` and `vercel-static/.gitkeep` would be uploaded. Then run `git check-ignore --no-index -v` with that file and confirm it excludes `.secrets/x`, `.env`, `.env.production`, `target/release/billing`, `crates/z-billing-service/.env` and `crates/z-billing-store/target/x`. A one-line note goes into `docs/vercel-rust-preview.md`.

## Fix 2: logging in the billing function (branch `vercel-function-logging`)

`api/billing.rs` never installs a subscriber, so `tracing` events are dropped. That includes the `ApiError::Internal` error log in `error.rs`. The fix adds a small `init_logging()` and calls it first in `main`, so startup failures are logged too.

- It builds `tracing_subscriber::fmt()` with `EnvFilter` from `RUST_LOG`, falling back to `info`.
- It writes to stderr with `.with_ansi(false)` and `.without_time()`. Vercel captures the process's stdout and stderr and adds its own timestamps.
- It uses `try_init()` and ignores its error, with a comment explaining why. It can only fail if a subscriber is already set.

The root `Cargo.toml` gains `tracing-subscriber = { version = "0.3", features = ["env-filter"] }`. The service already uses that crate, so only the root package's entry in `Cargo.lock` changes.

The checks are:
- `cargo build --locked -p z-billing-vercel --bin billing` succeeds.
- `cargo tree -p z-billing-vercel -e normal | grep -i rocksdb` prints nothing.
- If its prerequisites are present, `scripts/test-vercel-bridge.py` passes and its output shows log lines from the function, such as "Received Stripe webhook". If the script hides stderr, run the built binary briefly against the local cluster instead.

## Fix 3: atomic native Stripe webhooks (branch `atomic-native-stripe-webhooks`)

### How it works today

In `stripe_webhook` (`handlers/webhooks.rs` lines 98-131), three things happen separately on pool connections: `has_webhook_event`, then the handler, then `record_webhook_event`. Two copies of one event can both pass the check. If anything fails after `add_credits` commits, the event stays unrecorded and Stripe's retry grants again. That failure can come from `put_account` on line 908 or from the final record. `handle_subscription_update` has the same problem in its referral grant. It also overwrites `balance_cents` from a stale read, which can lose a concurrent usage debit.

### The design

The model is the compat path in `compat/stripe_events.rs`. On PostgreSQL, the native path claims the event inside a transaction with `INSERT INTO processed_webhooks ... ON CONFLICT DO NOTHING`. A concurrent duplicate blocks on the unique key until the first transaction commits or rolls back. Every read and write of the handling then uses that same transaction, and one commit finishes the job. Any error drops the transaction, which rolls back the grant and the claim together, so the 5xx lets Stripe retry cleanly.

```mermaid
flowchart LR
  A[verify + parse] --> B[compat dispatch]
  B -->|not handled| C[BEGIN; claim event_id]
  C -->|already claimed| D[200 duplicate]
  C -->|claimed| E[handler reads/writes via tx]
  E -->|error| F[rollback -> 5xx, Stripe retries]
  E --> G[COMMIT] --> H[after-commit notices] --> I[200]
```

**Store crate.** `crates/z-billing-store/src/postgres.rs` moves to `postgres/mod.rs`, and a new `postgres/conn.rs` adds connection-level async functions. Each takes `&mut sqlx::PgConnection`, has an `# Errors` doc and contains no begin or commit:
- `get_account`, plus `lock_account`, which does the same read `FOR UPDATE`.
- `find_account_by_stripe_customer`.
- `put_account`.
- `add_credits`: an update with `RETURNING`, then the ledger insert.
- `sum_monthly_allowance_since` and `has_referral_bonus`.
- `claim_webhook_event`, which returns `true` only when this call inserted the row.

The matching `PgStore` trait methods delegate to these, so the SQL lives in one place. `add_credits` keeps its own begin and commit around the call. The row types become `pub(super)`. The `Store` trait itself does not change.

**Service crate.** A new `handlers/webhook_ledger.rs` (`pub(crate)`) holds two types.

- `Ledger<'s>` is an enum. Its `Postgres` variant wraps `sqlx::Transaction<'static, Postgres>`. Its `Store` variant wraps `&'s dyn Store` plus the event it claimed.
  - `begin` chooses the variant from `payments_pool()`.
  - `claim(event_id, source)`, then async versions of the six account operations, then `settle_checkout`, then `commit`.
  - On Postgres, `get_account` locks the row. `settle_checkout` claims the same key as today, `native:stripe:checkout:{session}` with source `stripe`, so sessions already settled in production stay deduplicated. It then credits through `conn::add_credits` in the same transaction.
  - The `Store` variant keeps today's non-atomic behaviour for RocksDB, where the claim is a `has_webhook_event` check and the record is written at commit. A doc comment says only PostgreSQL is atomic.
- `Notice` covers side effects deferred until after commit: the balance broadcast, Mixpanel tracking and the ZOS pro-status sync. A rolled-back grant then never broadcasts or tracks, a retry does not track twice, and no network call happens while row locks are held.

**Webhook handler.** In `stripe_webhook`, after compat dispatch: begin the ledger. If the claim reports a duplicate, return `received: true`. Otherwise dispatch to the handlers, commit, then run the notices. The six Stripe handlers and `extract_user_id` take the ledger and notices, for example through a small context struct. They stop touching `state.store`, which also prevents a second pool connection while the transaction holds one. The Vercel pool has only four connections. `extract_user_id` becomes async and propagates database errors instead of swallowing them, because an error aborts the transaction anyway. Business logic is unchanged. The Lago webhook is out of scope.

### Tests

- A new `crates/z-billing-service/tests/stripe_native_webhooks.rs` uses `#[sqlx::test(migrations = "../z-billing-store/migrations")]` with `#[ignore = "requires disposable PostgreSQL"]`. It follows the same style as `payments_compat.rs:409-491`, with a `TestServer`, a signed `deliver` closure and `tokio::join!`.
  - `invoice_paid_grants_credits_exactly_once` sets `STRIPE_PRICE_PRO=price_fixture_pro` and inserts an account with `stripe_customer_id='cus_native'`. Its event is an `invoice.paid` with `billing_reason` `subscription_cycle` and a Pro line.
  - It first adds a `CHECK (last_monthly_grant_at IS NULL)` constraint. The delivery returns 5xx, and the balance, the ledger rows and `processed_webhooks` all stay empty.
  - It drops the constraint and sends the same event twice concurrently. Both return `{"received":true}`. The balance equals `Plan::Pro.monthly_credits()`, there is exactly one `monthly_allowance` row and one `processed_webhooks` row, and `last_monthly_grant_at` is set.
  - A sequential replay changes nothing.
  - `sqlx::test` runs a current-thread runtime, where `block_in_place` panics. The test therefore also proves the PostgreSQL path never falls back to the sync `PgStore`. The old code fails it.
- A second test sends a native payment-mode `checkout.session.completed` twice concurrently and checks that it credits once.
- A store-crate `#[sqlx::test] #[ignore]` test covers the connection functions. It checks that a claim followed by `add_credits` and a rollback leaves no trace, and that a second claim after commit returns false.

### Checks

- Build with `cargo build -p z-billing-service`.
- Run `cargo test -p z-billing-service --features rocksdb-backend` and `cargo test -p z-billing-store`.
- Under `env -i` with the local cluster:
  - `cargo test -p z-billing-service --features rocksdb-backend --test payments_compat --test stripe_native_webhooks -- --include-ignored`
  - `cargo test -p z-billing-service --features rocksdb-backend --lib compat:: -- --include-ignored`
  - `cargo test -p z-billing-store -- --include-ignored`
- Run `cargo clippy -p z-billing-store -p z-billing-service` with no warnings on new or changed lines. The repo already has pedantic warnings, so this does not demand zero overall.
- Run `rustfmt` only on new files. `webhooks.rs` is not rustfmt-clean today, and unrelated code is not reformatted.

## Shipping and report

Each branch starts with `git_start_task` and ends with `git_ship`, in this order: vercelignore, logging, webhooks. Once they merge, `git log origin/main` gives the merge SHAs for the report to COO9. The report also names what stays open: the Lago webhook has the same check-then-record pattern, and its `subscription.started` grants credits. The RocksDB path stays non-atomic by design.
