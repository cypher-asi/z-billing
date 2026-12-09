---
name: Fix double monthly allowance at renewal
overview: Make each subscription period receive its monthly allowance exactly once, whichever of the lazy grant and invoice.paid lands first, by having invoice.paid deduct what the period already received and by running the lazy grant as a locked PostgreSQL transaction.
created_at: 2026-12-07T20:52:12Z
author: 1569e6828de00c44736a36c222de04492c0e62f7f63fab0fe22f257ebc5670cd
model: claude/claude-opus-5-5
machine: aura-rus694-1569
todos:
- id: ledger
  content: Add Ledger::begin_unclaimed for non-webhook grants
  status: pending
- id: lazy
  content: Make try_monthly_allowance an atomic locked ledger transaction; update callers and rocks tests
  status: pending
- id: invoice
  content: invoice.paid full grants deduct allowance already granted since the invoice period start; unit tests
  status: pending
- id: dbtests
  content: 'PostgreSQL tests: both orders, duplicate/concurrent delivery; run against throwaway Postgres'
  status: pending
- id: docs
  content: Record the design decision in docs/spec/v0.1.0/03-accounts.md
  status: pending
- id: ship
  content: cargo test/clippy, git_ship
  status: pending
---

# Fix double monthly allowance at renewal

Make each subscription period receive its monthly allowance exactly once, whichever of the lazy grant and invoice.paid lands first, by having invoice.paid deduct what the period already received and by running the lazy grant as a locked PostgreSQL transaction.

## Todos

- [ ] Add Ledger::begin_unclaimed for non-webhook grants
- [ ] Make try_monthly_allowance an atomic locked ledger transaction; update callers and rocks tests
- [ ] invoice.paid full grants deduct allowance already granted since the invoice period start; unit tests
- [ ] PostgreSQL tests: both orders, duplicate/concurrent delivery; run against throwaway Postgres
- [ ] Record the design decision in docs/spec/v0.1.0/03-accounts.md
- [ ] cargo test/clippy, git_ship

<!-- end of generated header: edit below -->

## Design

REV87 offered two fixes. This plan uses the first: `invoice.paid` checks what its period already received. The lazy grant stays as the backstop for a lost renewal, and Stripe's retries already cover a failed delivery.

- `invoice.paid` with `subscription_create` or `subscription_cycle` reads the new period's start from the invoice. It uses the plan line's `period.start` and falls back to the invoice's `period_end`, which equals the new period's start for both billing reasons. It sums the `monthly_allowance` entries since that start and grants `plan_credits - already_granted`, never less than zero. If the lazy grant got there first, this grants nothing. If the plan went up at renewal, it grants only the difference.
- `try_monthly_allowance` becomes async and runs on the webhook `Ledger`. It locks the account row with `FOR UPDATE`, checks eligibility again on the locked row, grants, stamps `last_monthly_grant_at` and commits, all in one transaction. The balance broadcast goes out after the commit. A cheap check on the caller's snapshot still returns early on the hot path. That early return is safe because `last_monthly_grant_at` only moves forward.
- `invoice.paid` already locks the same account row before it reads the sum, so the two paths run one after the other. Duplicate deliveries of one event are still rejected by the event claim. A second event for the same period finds the allowance already granted.
- The local RocksDB `Store` keeps its non-transactional behaviour.

## Where

- `handlers/webhook_ledger.rs`: add `Ledger::begin_unclaimed`, a transaction with no webhook claim. The local event id becomes optional.
- `handlers/credits.rs`: rewrite `try_monthly_allowance` as async on the ledger, and update the callers in `credits.rs` and `usage.rs`.
- `handlers/webhooks.rs`: add `invoice_period_start`, apply the deduction to full grants, and add unit tests.
- `tests/monthly_allowance_renewal.rs`: new PostgreSQL tests marked `#[ignore]` that use `sqlx::test`. They cover lazy grant then invoice, invoice then lazy grant, and a duplicate concurrent invoice delivery alongside concurrent lazy grants.
- `docs/spec/v0.1.0/03-accounts.md`: record the decision.

## Verification

- Run `cargo test -p z-billing-service` and `cargo clippy`.
- Run the ignored DB tests against a throwaway Postgres in Docker.
- Ship through the merge queue without touching `.github/workflows` or `vercel.json`.
