---
name: Stop put_account overwriting balances
overview: Replace the whole-row account upsert with an insert-if-absent and a field-only patch so no settings, subscription or grant-stamp write can lose a concurrent grant, usage charge or refill; balances move only through atomic increments.
created_at: 2026-12-07T21:09:10Z
author: f10b261a2f9c2e8d0df9fe28d29512852f2c5676c28b392bf21c1fff8cadefa0
model: claude/claude-opus-5-5
machine: aura-rus695-f10b
todos:
- id: core-patch
  content: Add AccountPatch to z-billing-core with apply() and unit tests
  status: pending
- id: store
  content: Replace put_account with create_account/update_account/get_or_create_account in Store, PgStore, conn and RocksStore; update store tests
  status: pending
- id: service
  content: Move service call sites (credits, subscriptions, accounts, usage, webhooks, ledger) to the new writes; daily/signup grants in a locked ledger transaction
  status: pending
- id: pg-tests
  content: Add PostgreSQL race tests for each affected path and run them against throwaway Postgres
  status: pending
- id: spec
  content: Record the design in docs/spec/v0.1.0/03-accounts.md
  status: pending
- id: verify-ship
  content: Workspace build, tests, clippy; git_ship
  status: pending
---

# Stop put_account overwriting balances

Replace the whole-row account upsert with an insert-if-absent and a field-only patch so no settings, subscription or grant-stamp write can lose a concurrent grant, usage charge or refill; balances move only through atomic increments.

## Todos

- [ ] Add AccountPatch to z-billing-core with apply() and unit tests
- [ ] Replace put_account with create_account/update_account/get_or_create_account in Store, PgStore, conn and RocksStore; update store tests
- [ ] Move service call sites (credits, subscriptions, accounts, usage, webhooks, ledger) to the new writes; daily/signup grants in a locked ledger transaction
- [ ] Add PostgreSQL race tests for each affected path and run them against throwaway Postgres
- [ ] Record the design in docs/spec/v0.1.0/03-accounts.md
- [ ] Workspace build, tests, clippy; git_ship

<!-- end of generated header: edit below -->

## Design

`put_account` goes away from the `Store` trait and from `postgres::conn`. Two narrower writes replace it:

- `create_account(&Account) -> bool` inserts the row only if it is absent (`ON CONFLICT DO NOTHING`). It never touches an existing row, so seeding a balance is only possible for a brand-new account.
- `update_account(&UserId, &AccountPatch) -> Account` sets only the fields named in the patch, plus `updated_at`, in one `UPDATE … RETURNING *`. `AccountPatch` (in `z-billing-core`) has no balance or lifetime-total fields, so a patch cannot write them.
- `get_or_create_account` is a default trait method built on the two.

Balance and lifetime totals keep changing only through `add_credits`, `process_usage` and `update_balance`, which are `SET x = x + $n` updates.

## Call sites

- Auto-refill settings, subscription setup (`subscribe_zero_pro`, after its Stripe calls), account creation and auto-create paths use `update_account` / `create_account` instead of read-modify-write.
- The daily and signup grants move into one locked transaction (`Ledger::begin_unclaimed`), like RUS694's monthly backstop: lock, re-check the stamp, credit, stamp with a patch, commit, then broadcast. This also makes each grant at-most-once per day / per account on PostgreSQL.
- The monthly backstop and `invoice.paid` stamp `last_monthly_grant_at` with a patch instead of re-reading and writing the row.
- Webhook handlers use `Ledger::get_or_create_account` (locked) and `Ledger::update_account`. Event claim, grant and stamps still commit together and notices still publish after commit.
- RocksDB implements both under its existing balance mutex.

## Tests

PostgreSQL `#[ignore]` tests hold a concurrent grant or usage charge's row lock while each affected write runs, then commit and assert the balance and lifetime totals include it. Run against a throwaway Docker Postgres. The spec `docs/spec/v0.1.0/03-accounts.md` records the design.
