---
name: 'zpay-migrate: read-only diagnostics on failure'
overview: When zpay-migrate refuses or fails, print read-only facts about the database it reached (identity, schemas, tables, _sqlx_migrations rows next to this build's checksums) so the deploy log tells a wrong DATABASE_URL apart from a database holding another app's migrations.
created_at: 2026-12-12T04:32:00Z
author: 297adf49460550440b2c2a8a89ce2d42ccdd3aff1b6ce4a84db083c1f0912567
model: claude/claude-opus-5-5
machine: aura-rus870-297a
todos:
- id: module
  content: Add migrate/diagnose.rs with diagnose(), Diagnosis Display, shorten() and unit tests
  status: pending
- id: binary
  content: 'Call diagnostics from zpay-migrate on failure (connect failure: URL facts only)'
  status: pending
- id: pgtests
  content: 'PostgreSQL tests: diagnose after refusal, binary stderr has no secrets'
  status: pending
- id: docs
  content: Document diagnostics in production-migrations.md, ci.yml comment, vercel-rust-preview.md, changelog if present
  status: pending
- id: ship
  content: cargo test/clippy, run pg tests locally in docker, git_ship
  status: pending
---

# zpay-migrate: read-only diagnostics on failure

When zpay-migrate refuses or fails, print read-only facts about the database it reached (identity, schemas, tables, _sqlx_migrations rows next to this build's checksums) so the deploy log tells a wrong DATABASE_URL apart from a database holding another app's migrations.

## Todos

- [ ] Add migrate/diagnose.rs with diagnose(), Diagnosis Display, shorten() and unit tests
- [ ] Call diagnostics from zpay-migrate on failure (connect failure: URL facts only)
- [ ] PostgreSQL tests: diagnose after refusal, binary stderr has no secrets
- [ ] Document diagnostics in production-migrations.md, ci.yml comment, vercel-rust-preview.md, changelog if present
- [ ] cargo test/clippy, run pg tests locally in docker, git_ship

<!-- end of generated header: edit below -->

## What changes

A new module `crates/z-billing-store/src/migrate/diagnose.rs` exposes `migrate::diagnose(conn)`. It opens its own transaction, makes it `READ ONLY` with a 10 s `statement_timeout`, reads the facts and rolls back. It returns a `Diagnosis` whose `Display` is the block the binary prints.

The binary `zpay-migrate` calls it only on failure, after the existing error lines, on the same connection (sqlx rolls back the failed upgrade transaction first). If the connection itself failed, it prints only what the URL names. If the diagnostics fail, it says so in one line. On success the output is unchanged, and the exit code is always the same as before.

## What it prints

- The host and port the URL names, the database, the user, and the server version, read from the server (`current_database()`, `current_user`, `server_version`).
- `current_schema()` and `search_path`.
- Every non-system schema with its table count, and the first 40 table names of the current schema with the total.
- Every `_sqlx_migrations` row of the current schema: version, description, success and the first 12 hex digits of its checksum. Next to each one goes what this build expects for that version (description and checksum prefix, and whether they match), or "unknown to this build". After that it lists the build's migrations that have no record. Output stops at 500 rows.

## Secrets and masking

The password and the URL are never read into the output. Under Actions the tool already masks the full host and user, so printing them in full would show only `***`. They are shortened instead (`ep-…3456.eu-central-1.aws.neon.tech`, `zpa…ner`). These shortened forms never contain the whole masked value, but are enough to compare with the Neon console. Text that comes from the database is escaped (`escape_debug`), so a description can't inject a workflow command like `::add-mask::` or a newline.

## Tests and docs

- Unit tests cover the shortening rules, the escaping, and the exact `Display` lines of a fixed `Diagnosis`.
- PostgreSQL tests in `tests/migrate.rs`:
  - A database that holds another app's 0001 is refused, and `diagnose` on the same connection reports the database, its tables and the row with differing checksums, and changes nothing.
  - The `zpay-migrate` binary run against such a database exits 1, prints the block on stderr, and never prints the URL or the password.
- `docs/production-migrations.md` gets a section on the diagnostics. The ci.yml comment and `docs/vercel-rust-preview.md` each get one sentence about them.

## Decisions

- Host and user are shortened, not printed in full. They stay masked, because the repository's logs are public and a full value would show only as `***`.
- Diagnostics print on failure only, on stderr, so the success output stays the same.
