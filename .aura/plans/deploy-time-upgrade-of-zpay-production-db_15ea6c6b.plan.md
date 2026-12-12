---
name: Deploy-time upgrade of zpay_production_db
overview: A reconciling migration runner (`zpay-migrate`) that brings zpay_production_db up to the migrations on main in one transaction, run by deploy-production before every Vercel release, so 0017 and 0018 (and later migrations) land automatically and a deploy never goes out against an unmigrated database.
created_at: 2026-12-12T02:15:35Z
author: 313e7e4712ef4f7dbf358dee5e4f3074a2732a6dbea1f627b48b24ebf53d29ab
model: claude/claude-opus-5-5
machine: aura-rus860-313e
todos:
- id: runner
  content: Catalog snapshot, reference build, planner and executor in z-billing-store::migrate
  status: pending
- id: binary
  content: zpay-migrate binary (apply, --dry-run, status) with masking and step summary; service main uses runner
  status: pending
- id: tests
  content: Planner unit tests and disposable-Postgres integration tests
  status: pending
- id: ci
  content: Package binary in ci, require DATABASE_URL and migrate before deploy in deploy-production
  status: pending
- id: docs
  content: docs/production-migrations.md and pointers in existing docs
  status: pending
- id: ship
  content: Run tests and clippy, ship through the merge queue
  status: pending
---

# Deploy-time upgrade of zpay_production_db

A reconciling migration runner (`zpay-migrate`) that brings zpay_production_db up to the migrations on main in one transaction, run by deploy-production before every Vercel release, so 0017 and 0018 (and later migrations) land automatically and a deploy never goes out against an unmigrated database.

## Todos

- [ ] Catalog snapshot, reference build, planner and executor in z-billing-store::migrate
- [ ] zpay-migrate binary (apply, --dry-run, status) with masking and step summary; service main uses runner
- [ ] Planner unit tests and disposable-Postgres integration tests
- [ ] Package binary in ci, require DATABASE_URL and migrate before deploy in deploy-production
- [ ] docs/production-migrations.md and pointers in existing docs
- [ ] Run tests and clippy, ship through the merge queue

<!-- end of generated header: edit below -->

## Why deploy time, not service start

The Vercel function starts many instances cold and in parallel; migrating there would put DDL on the request path and the new code would already be live before the schema exists. The conventional choice for a prebuilt Vercel deploy is a release step: migrate first, deploy only if that succeeded. `deploy-production` already runs serially (`concurrency: vercel-production`), so it is the one place that migrates.

## Runner: `z_billing_store::migrate` and the `zpay-migrate` binary

- One transaction for the whole run, under `pg_advisory_xact_lock` with the same key sqlx's migrator uses, so it serializes with any sqlx migrator and either moves the database to the full new state or leaves it untouched. Works through a pooled connection too.
- Reference schema: inside a savepoint it creates a scratch schema, runs every embedded migration there one by one and snapshots the catalog after each (tables, columns with type, nullability and default, constraints, standalone indexes, triggers, functions), then rolls the savepoint back. Same server version as production, nothing persisted, no hand-written fingerprints, so new migrations (RUS859's) are covered automatically.
- Planning is a pure function of the snapshots, the live schema and `_sqlx_migrations`: migrations whose schema is fully present are adopted (record written, SQL not run); a record whose checksum is stale but whose schema is present is re-recorded; absent ones are applied in order; a partially present migration is completed only when it is pure DDL and only columns or indexes on existing tables are missing (the history of 0003), otherwise the run fails and lists what is missing. Failed (dirty) records fail the run. Nothing is ever dropped.
- After planning it re-snapshots and checks that the live schema contains the full reference schema; otherwise it fails without committing.
- Output: one line per migration and a summary (`production schema: 18/18 recorded, latest 0018_billing_catalog`), written to stdout and the GitHub step summary. Under GitHub Actions it masks the URL's host, user and password first. Modes: `apply`, `--dry-run` (same work, rolled back), `status` (read-only).
- The long-running service binary uses the same runner instead of `sqlx::migrate!().run`.

## Pipeline

- `ci` packages the tested `zpay-migrate` binary next to the Vercel output with its SHA-256.
- `deploy-production` requires the environment secret `DATABASE_URL` in "Check release settings" (clear error naming the one user step), then runs "Migrate production database" before `vercel deploy`. A failed migration stops the release.

## Tests and docs

- Unit tests for the planner (table-driven). Integration tests (`#[ignore = "requires disposable PostgreSQL"]`, picked up by `scripts/test-postgres.py`) on fresh databases of the disposable server: empty DB, fully sqlx-migrated, tables without any record, records missing for some, old 0003 checksum with missing columns, a hand-applied partial migration that must fail, billing rows unchanged, idempotent second run.
- `docs/production-migrations.md`: how production is migrated, the one secret, how to add a migration, how to read the state.

## Decisions

- Migrate at deploy time in `deploy-production`, not at function start.
- Secret name `DATABASE_URL` on `zpay-vercel-production-env`, Neon's direct (unpooled) connection string of zpay_production_db preferred.
- Unknown records (a newer migration from a rolled-back release) produce a warning, not a failure.
