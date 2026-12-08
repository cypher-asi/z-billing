---
name: Production connectivity only
overview: Run only `SELECT 1` if the main checkout supplies a usable unpooled URL; otherwise report the credential configuration blocker.
created_at: 2026-12-08T17:14:34Z
author: 4c4d9df5e4d29063b9b7c16da4c89b706392f36042d3722550891f40a1ff70a2
machine: local
todos:
- id: connect
  content: Report one SELECT 1 result or a sanitized connection blocker.
  status: completed
---

# Production connectivity only

Run only `SELECT 1` if the main checkout supplies a usable unpooled URL; otherwise report the credential configuration blocker.

## Todos

- [x] Report one SELECT 1 result or a sanitized connection blocker.

<!-- end of generated header: edit below -->

## Connection test
The current `.env.local` did not provide a usable `DATABASE_URL_UNPOOLED` during the precheck. If available at execution, use it in memory for one bounded `SELECT 1`, with no schema queries, migration checks or project edits.
