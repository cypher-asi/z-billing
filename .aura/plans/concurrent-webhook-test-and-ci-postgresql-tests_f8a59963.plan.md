---
name: Concurrent webhook test and CI PostgreSQL tests
overview: Prove the atomic Stripe event claim end to end over real HTTP, and run every PostgreSQL-only ignored test in CI.
created_at: 2026-12-07T21:37:41Z
author: eee78aeaeab376a07d3cc6d8adca96d1524307e5170bf96b6e6f426a15d3af2b
model: claude/claude-opus-5-5
machine: aura-rus696-eee7
todos:
- id: test
  content: Write the concurrent HTTP webhook test and run it on throwaway Postgres
  status: pending
- id: neg
  content: Show it fails with a non-atomic claim, then restore
  status: pending
- id: script
  content: Add scripts/test-postgres.py selection script and normalize ignore reasons
  status: pending
- id: wf
  content: Write .github/workflows/postgres-tests.yml
  status: pending
- id: ship
  content: Full build/tests/clippy, changelog, ship test; ship or save workflow
  status: pending
---

# Concurrent webhook test and CI PostgreSQL tests

Prove the atomic Stripe event claim end to end over real HTTP, and run every PostgreSQL-only ignored test in CI.

## Todos

- [ ] Write the concurrent HTTP webhook test and run it on throwaway Postgres
- [ ] Show it fails with a non-atomic claim, then restore
- [ ] Add scripts/test-postgres.py selection script and normalize ignore reasons
- [ ] Write .github/workflows/postgres-tests.yml
- [ ] Full build/tests/clippy, changelog, ship test; ship or save workflow

<!-- end of generated header: edit below -->

## Concurrent webhook test
A new `crates/z-billing-service/tests/concurrent_stripe_webhook.rs` serves the real router on a loopback TCP port (axum serve, multi-thread runtime, PgStore on its own throwaway database like `account_write_races.rs`). Eight tasks wait on a barrier and POST the same signed `invoice.paid` (subscription_cycle, no period, so only the event claim dedupes it). Every response must be 200 `{"received":true}`; the balance, ledger rows and `processed_webhooks` rows must show exactly one grant. A second round repeats with a fresh event to make sure the race is actually exercised across rounds.

To show the test catches a non-atomic claim, temporarily swap `Ledger::begin` back to the pre-q26 check-then-record pattern, run, record the failure, restore.

## CI selection
The rule: a test target runs with `--ignored` in the Postgres job only when every `#[ignore]` in it says "PostgreSQL" in its reason. `scripts/test-postgres.py` scans each package's `src/` (lib target) and `tests/*.rs` (integration targets), runs the qualifying ones, and fails if a target mixes PostgreSQL ignores with others (so none is silently skipped). Stripe/manual/live tests (`stripe_integration`, `credits`, `live_api`) are excluded by that rule. Normalize the "requires local PostgreSQL" reasons to the same wording.

## Workflow
A new `.github/workflows/postgres-tests.yml` (not `ci.yml`, which holds the deploy job ENG102 is changing) with a `postgres:16` service and `DATABASE_URL`, running the script. If the push of that file is refused, keep it on a separate branch and report it.
