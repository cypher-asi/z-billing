---
name: Retry one production SELECT 1
overview: Test the current unpooled URL once without inspecting schema or migration history.
created_at: 2026-12-08T17:17:35Z
author: 4c4d9df5e4d29063b9b7c16da4c89b706392f36042d3722550891f40a1ff70a2
machine: local
todos:
- id: retry-select
  content: Run the single connection test and report its result or sanitized blocker.
  status: completed
---

# Retry one production SELECT 1

Test the current unpooled URL once without inspecting schema or migration history.

## Todos

- [x] Run the single connection test and report its result or sanitized blocker.

<!-- end of generated header: edit below -->

## Connection retry
Read `DATABASE_URL_UNPOOLED` from the main checkout’s `.env.local` at execution time without printing it. If usable, issue only `SELECT 1` with a connection timeout and report whether it returned `1`. Otherwise report the sanitized blocker. No project files or database records need to change.
