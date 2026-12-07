---
name: Fix Cargo configuration for offline Vercel packaging
overview: Isolate the q20 builder error with a controlled comparison, queue a one-file compatibility fix, and run the webhook checks on the executable emitted from the actual merge.
created_at: 2026-12-07T18:15:13Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: fix
  content: Reproduce the q20 failure and validate the minimal Cargo config fix.
  status: pending
- id: queue
  content: Queue the focused fix and identify the actual merge SHA.
  status: pending
- id: verify
  content: Build the merge, test its mapped binary with disposable storage, and report results.
  status: pending
---

# Fix Cargo configuration for offline Vercel packaging

Isolate the q20 builder error with a controlled comparison, queue a one-file compatibility fix, and run the webhook checks on the executable emitted from the actual merge.

## Todos

- [ ] Reproduce the q20 failure and validate the minimal Cargo config fix.
- [ ] Queue the focused fix and identify the actual merge SHA.
- [ ] Build the merge, test its mapped binary with disposable storage, and report results.

<!-- end of generated header: edit below -->

## Separate prerequisites from the package failure
CLI 63.1.2’s installed `@vercel/rust` reads `cargoBuildConfiguration?.build.target`. q20 supplies `.cargo/config.toml` with `[env]` but no `[build]`; valid Cargo configuration triggers a builder exception. Use an immutable q20 export and the same network-denied native fixture for both runs. Check availability of the CLI, cached Rust dependencies, native compiler and synthetic project settings before comparing. Missing cloud settings or an offline cross-compiler are separate prerequisites, not a reason to link a project or install software from the network.

## Make the smallest compatible change
Add a commented, empty `[build]` table to `.cargo/config.toml`, preserving the RocksDB C++ flag and Cargo’s native target default. Verify that the unchanged fixture fails and the corrected one packages the billing function. Inspect the catch-all rewrite, static output and file mapping; do not treat a successful Cargo compile alone as packaging evidence. Queue only the config fix on a fresh branch; leave workflows and provider configuration untouched.

## Verify the landed artifact
Confirm the queue merge SHA is on remote main and build a fresh export without reusing the candidate executable. Resolve the emitted function’s executable mapping, verify file identity with the binary used by `scripts/test-vercel-bridge.py`, and run the harness against disposable socket-only PostgreSQL with synthetic credentials and scheduler disabled. Report valid, modified and replayed responses plus receipt count, distinguishing local bridge evidence from hosted ingress. Remove scratch storage and notify REV80 and COO9; do not deploy.
