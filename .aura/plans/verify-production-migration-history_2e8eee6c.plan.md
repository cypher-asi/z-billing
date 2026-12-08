---
name: Verify production migration history
overview: Compare the live SQLx migration ledger with the 14 migration files at `2ceebeaa`, without applying migrations or changing the database.
created_at: 2026-12-08T17:07:13Z
author: 4c4d9df5e4d29063b9b7c16da4c89b706392f36042d3722550891f40a1ff70a2
machine: local
todos:
- id: verify
  content: Read the production ledger and report the comparison or sanitized blocker.
  status: completed
---

# Verify production migration history

Compare the live SQLx migration ledger with the 14 migration files at `2ceebeaa`, without applying migrations or changing the database.

## Todos

- [x] Read the production ledger and report the comparison or sanitized blocker.

<!-- end of generated header: edit below -->

## Read-only comparison
Use `DATABASE_URL_UNPOOLED` from the main checkout’s `.env.local` in memory only. Query `_sqlx_migrations` in a read-only transaction and compare version, success and SHA-384 checksum with the exact Git blobs under `crates/z-billing-store/migrations` at `2ceebeaa`. Report pending, failed, mismatched or unexpected versions. If the query cannot run, report the sanitized reason rather than inferring status. No project files need changing.
