---
name: Retry production authentication and migration check
overview: Test the refreshed unpooled connection with a read-only query and compare the live SQLx ledger with main if authentication succeeds.
created_at: 2026-12-08T17:13:50Z
author: 4c4d9df5e4d29063b9b7c16da4c89b706392f36042d3722550891f40a1ff70a2
machine: local
todos:
- id: retry
  content: Verify authentication and report the migration comparison or sanitized blocker.
  status: pending
---

# Retry production authentication and migration check

Test the refreshed unpooled connection with a read-only query and compare the live SQLx ledger with main if authentication succeeds.

## Todos

- [ ] Verify authentication and report the migration comparison or sanitized blocker.

<!-- end of generated header: edit below -->

## Verification
Read only the current `DATABASE_URL_UNPOOLED` assignment from the main checkout’s `.env.local` into memory. Use a bounded read-only transaction and `SELECT 1` to verify authentication. Compare `_sqlx_migrations` versions, success flags and SHA-384 checksums against the committed migration files on `main`. Report authentication and migration results separately without credentials or raw errors. No project files or database records need changing.
