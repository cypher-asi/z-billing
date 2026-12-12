---
name: Queue checks match main CI
overview: One script, scripts/ci-check.sh, runs the checks of GitHub's "Build and test" job (minus the Vercel prebuilt steps) and the PostgreSQL tests; ci.yml and the merge queue (.aura/merge-queue.toml) both call it.
created_at: 2026-12-12T02:26:07Z
author: c2d6bc0e0a6c676acb88f880e12b2dff02074819f0e03bd0d78adc41f2f70122
model: claude/claude-opus-5-5
machine: aura-eng190-c2d6
todos:
- id: script
  content: Write scripts/ci-check.sh (build, test, postgres groups) and a throwaway-Postgres helper
  status: pending
- id: ci
  content: Make ci.yml and postgres-tests.yml call the script
  status: pending
- id: queue
  content: Add .aura/merge-queue.toml pointing build/test/preship at the script
  status: pending
- id: run
  content: Run the full script locally, cold and warm, and time it
  status: pending
- id: ship
  content: Ship, then verify a queue run uses the script and main CI stays green
  status: pending
---

# Queue checks match main CI

One script, scripts/ci-check.sh, runs the checks of GitHub's "Build and test" job (minus the Vercel prebuilt steps) and the PostgreSQL tests; ci.yml and the merge queue (.aura/merge-queue.toml) both call it.

## Todos

- [ ] Write scripts/ci-check.sh (build, test, postgres groups) and a throwaway-Postgres helper
- [ ] Make ci.yml and postgres-tests.yml call the script
- [ ] Add .aura/merge-queue.toml pointing build/test/preship at the script
- [ ] Run the full script locally, cold and warm, and time it
- [ ] Ship, then verify a queue run uses the script and main CI stays green

<!-- end of generated header: edit below -->

## Where the queue's commands come from

The merge queue (aura-harness `aura-exec-merge-queue/src/config.rs`) reads `build` and `test` from `.aura/merge-queue.toml` on the target branch's commit. zpay has no such file, so it infers `cargo build --workspace --all-targets` and `cargo test --workspace`, which miss the operator-app checks, `--locked` and the bridge smoke test. The file is read from main, so the new commands gate the entries after this one lands, not this entry itself.

## The script

`scripts/ci-check.sh <group>...` with three groups:

- `build`: `cargo build --workspace --all-targets --locked`.
- `test`: `cargo test --workspace --locked`, the operator-app build, node tests and `check-coverage.py`, `cargo build --locked -p z-billing-vercel --bin billing`, and `scripts/test-vercel-bridge.py`.
- `postgres`: `scripts/test-postgres.py` against `DATABASE_URL`, or, when unset, a throwaway local cluster the script starts and removes.

Steps that need PostgreSQL server binaries install them with `sudo -n apt-get` when missing (the same logic as CI's current "Point pg_config" step). If they can't be installed, CI fails; outside CI the steps are skipped with a loud `SKIPPED` line so the queue doesn't hold every entry.

## Callers

- `ci.yml` "Build and test": `scripts/ci-check.sh build` and `scripts/ci-check.sh test` replace the inline steps; the Vercel prebuilt steps stay inline after them.
- `postgres-tests.yml`: `scripts/ci-check.sh postgres` with its service container's `DATABASE_URL`.
- `.aura/merge-queue.toml`: `build = "bash scripts/ci-check.sh build"`, `test = "bash scripts/ci-check.sh test postgres"`, and the same as `preship`.

## Verification

Run the full script here from a cold and a warm target dir and record the times. Ship, then confirm a later queue entry's test step shows the script's output, and that GitHub CI on main stays green.
