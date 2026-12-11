---
name: Make RocksDB opt-in so the queue build stays under 10 minutes
overview: Turn off z-billing-store's default rocksdb-backend feature so `cargo build --workspace --all-targets` no longer compiles librocksdb-sys from source. The service's HTTP tests then use a new in-memory store, and the RocksDB backend stays available and tested behind its feature.
created_at: 2026-12-11T22:44:37Z
author: fdd9a85c75a07f93b66aa139f005fb4c5343920217f59c4e40cc53360595dcef
machine: local
todos:
- id: default-off
  content: Set z-billing-store default features to [] (superseded by full removal)
  status: completed
- id: memory-store
  content: Add MemoryStore test double with unit tests
  status: completed
- id: docs-lib
  content: Rewrite lib.rs crate docs
  status: completed
- id: service-tests
  content: Switch service tests to MemoryStore
  status: completed
- id: ci-docs
  content: CI/docs for opt-in RocksDB (superseded by full removal)
  status: completed
- id: remove-code
  content: Remove RocksDB code, deps, features, data_dir config; Postgres-only main; port credits.rs gated tests to MemoryStore
  status: completed
- id: remove-ci-config
  content: Remove RocksDB from CI workflows, .cargo/config.toml, .gitignore, vercel doc, inspect script comment
  status: completed
- id: spec-docs
  content: Spec docs under docs/spec/v0.1.0 rewritten to PostgreSQL (subagent)
  status: completed
- id: verify
  content: Cold build timing, workspace tests, clippy
  status: in_progress
- id: ship
  content: Ship through the merge queue and report to COO9
  status: pending
---

# Make RocksDB opt-in so the queue build stays under 10 minutes

Turn off z-billing-store's default rocksdb-backend feature so `cargo build --workspace --all-targets` no longer compiles librocksdb-sys from source. The service's HTTP tests then use a new in-memory store, and the RocksDB backend stays available and tested behind its feature.

## Todos

- [x] Set z-billing-store default features to [] (superseded by full removal)
- [x] Add MemoryStore test double with unit tests
- [x] Rewrite lib.rs crate docs
- [x] Switch service tests to MemoryStore
- [x] CI/docs for opt-in RocksDB (superseded by full removal)
- [x] Remove RocksDB code, deps, features, data_dir config; Postgres-only main; port credits.rs gated tests to MemoryStore
- [x] Remove RocksDB from CI workflows, .cargo/config.toml, .gitignore, vercel doc, inspect script comment
- [x] Spec docs under docs/spec/v0.1.0 rewritten to PostgreSQL (subagent)
- [~] Cold build timing, workspace tests, clippy
- [ ] Ship through the merge queue and report to COO9

<!-- end of generated header: edit below -->

## Why the queue build stalls

`cargo tree -i librocksdb-sys -e all --workspace` shows a single path into RocksDB: `z-billing-store` has `default = ["rocksdb-backend"]`. Both consumers, the root `z-billing-vercel` bridge and `z-billing-service`, already depend on the store with `default-features = false`, so the binaries we ship are PostgreSQL-only and never link RocksDB. But `cargo build --workspace` also builds `z-billing-store` as a workspace member with its own default features. Feature unification then turns RocksDB on for everyone, and librocksdb-sys (a large C++ build plus bzip2, lz4, zstd, zlib and snappy) runs for over 10 minutes without printing anything on this 8-core machine, which other agents are also using. The old cloud runner hid this behind a warm cache. FEN36's lead points at the same place.

Production doesn't use RocksDB. The service only falls back to it when built with `--features rocksdb-backend` and started without `DATABASE_URL`. The one thing that depends on the default today is the test suite. `crates/z-billing-service/tests/common.rs` (used by `accounts.rs`, `credits.rs`, `health.rs` and `usage.rs`) and `tests/stripe_integration.rs` open a `RocksStore` without any cfg gate. They compile only because of the unification above. The store's own `lib.rs` doc example also uses `RocksStore`.

## The change

- In `crates/z-billing-store/Cargo.toml`, set `default = []` and keep `rocksdb-backend` as an opt-in feature. The rocksdb dependency stays in `Cargo.lock`, so `--locked` still works.
- Add `crates/z-billing-store/src/memory.rs` with a public `MemoryStore` that implements `Store` over a `Mutex` of plain maps: accounts, transactions, a per-user index keyed by the transaction id bytes (the same order RocksDB uses, newest first), usage events, webhook event ids and native checkout claims. Port each method from `rocks.rs` line by line, keeping the same errors, the same lifetime-total bookkeeping, the `balance_after_cents` rewrite and duplicate detection. A poisoned lock maps to `StoreError::Database`. Export it from `lib.rs` and add a few unit tests: create/get, add_credits, process_usage with insufficient and duplicate events, list ordering with pagination, and native checkout claimed once.
- Rewrite the crate docs in `lib.rs` to describe all three backends (PostgreSQL, opt-in RocksDB, in-memory). Move the `RocksStore` `no_run` example onto `RocksStore` in `rocks.rs`, so it only compiles as a doctest when the feature is on.
- Switch `crates/z-billing-service/tests/common.rs` and `tests/stripe_integration.rs` from `RocksStore` to `MemoryStore`. Keep the `TempDir` for `data_dir`.
- Keep RocksDB covered. In `.github/workflows/ci.yml`, add a step after "Test workspace" that runs `cargo test --locked -p z-billing-store -p z-billing-service --features z-billing-store/rocksdb-backend,z-billing-service/rocksdb-backend`, and update the comment on the system packages step. In `.github/workflows/postgres-tests.yml`, correct the comment that says the store's tests build RocksDB. Leave its packages step as is.
- Update `docs/vercel-rust-preview.md` (around lines 21 and 97): RocksDB is now off by default everywhere and is tested in its own CI step. Leave the `CXXFLAGS` workaround in `.cargo/config.toml`, since opt-in RocksDB builds still need it on GCC 15+.

## How it gets verified

- `cargo tree -i librocksdb-sys -e features --workspace` reports no match, so RocksDB is gone from the default graph.
- Cold build: `rm -rf /tmp/zpay-cold && time CARGO_TARGET_DIR=/tmp/zpay-cold cargo build --workspace --all-targets --locked`. Record the wall time for the report. The target is well under 10 minutes, with no single crate silent for minutes.
- `cargo test --workspace --locked` passes, including the service HTTP tests now running on `MemoryStore`.
- The opt-in path still works: run the same `cargo test ... --features ...rocksdb-backend` command as the new CI step, in the background with a separate target dir. It is slow, but it isn't on the queue path.
- `cargo clippy --workspace --all-targets` shows no new warnings in the changed files.
- Ship with `git_ship` and watch the queue entry build on this machine.

## Decisions

- **Make RocksDB opt-in instead of linking a system librocksdb.** Arch has librocksdb 11 in `/usr/lib`, but librocksdb-sys 0.16 is built against 8.10 headers. Setting `ROCKSDB_LIB_DIR` in `.cargo/config.toml` would apply to every machine, including GitHub's Ubuntu runners that don't have the library, and would link across a major-version gap. Changing the default matches what every consumer already declares, and it removes the cost instead of moving it.
- **Use an in-memory store for the service's HTTP tests instead of gating those tests behind the feature.** Gating would quietly drop about 1,100 lines of default API coverage. `MemoryStore` keeps them running on every queue build. The `Store` trait docs already anticipated an in-memory backend for testing.
- **Keep RocksDB tests in GitHub CI, not the local queue.** That runner caches builds, so the RocksDB unit tests and the feature-gated service tests in `handlers/credits.rs` keep their coverage without bringing back the 10-minute stall here.
