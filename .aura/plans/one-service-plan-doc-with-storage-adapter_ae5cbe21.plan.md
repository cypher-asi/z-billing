---
name: One-service plan doc with storage adapter
overview: 'Write docs/architecture/one-service-plan.md: how zid-server becomes the single Vercel service, how storage becomes a config-selected adapter with a shared conformance suite, what cannot run on Vercel as-is, the self-custody decision, and the build split into ordered pieces with paths and checks. Land it through the merge queue.'
created_at: 2026-12-09T02:06:28Z
author: 3b2ffc335d50ec2f0f810f4aaa13e47f46d7a641e64fa259c3e205982c6223fc
model: claude/claude-opus-5-5
machine: aura-eng146-3b2f
todos:
- id: write-doc
  content: Write docs/architecture/one-service-plan.md
  status: pending
- id: ship
  content: Ship the doc through the merge queue and report to COO11
  status: pending
---

# One-service plan doc with storage adapter

Write docs/architecture/one-service-plan.md: how zid-server becomes the single Vercel service, how storage becomes a config-selected adapter with a shared conformance suite, what cannot run on Vercel as-is, the self-custody decision, and the build split into ordered pieces with paths and checks. Land it through the merge queue.

## Todos

- [ ] Write docs/architecture/one-service-plan.md
- [ ] Ship the doc through the merge queue and report to COO11

<!-- end of generated header: edit below -->

## Scope

Doc only, no code changes. It is based on ENG145's capability map (relayed by COO11), the current main (including ENG141's zid-prove), and a read of zid-storage, zid-server, zid-sessions, zid-integrations, zid-policy and zid-identity-core. The credential fixes (listing, set-primary and email removal) are out of scope because they are a separate todo.

## Content

- Inventory: which binaries stay separate (clients and dev tooling) and which functionality is unreachable today.
- Wiring for each unreachable piece: event publishers into an outbox, webhooks drained by cron, SSE replaced by polling plus a bounded storage-backed stream, API-key integration auth, admin routes behind an identity allowlist, and cron for cleanup and key rotation.
- Storage adapter: move RocksDB under `KvBackend` so every backend shares the `EncryptedStorage` behavior, add paged scans and compare-and-swap, select the backend with `STORAGE_BACKEND`, and run one public conformance suite on memory, RocksDB and Postgres.
- Vercel constraints and the recommended answer for each one.
- Self-custody decision: no separate component now, and any future escrow vault runs as its own Vercel service.
- Build pieces P1 to P8, each with its paths, dependencies and check, using zid-prove and `prove-local.sh` (on Postgres and on RocksDB) as the end-to-end checks.
