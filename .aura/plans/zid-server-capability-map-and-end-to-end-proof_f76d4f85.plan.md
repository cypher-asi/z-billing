---
name: zid-server capability map and end-to-end proof
overview: Map every zid-server endpoint and flow, and add a repeatable proof client plus a local harness that runs it against a throwaway Postgres-backed prod-mode server.
created_at: 2026-12-09T01:52:18Z
author: 79a1003cac408d136673187dc7429cae739b4a05e195f5374cffd15deb0cfb72
model: claude/claude-opus-5-5
machine: aura-eng141-79a1
todos:
- id: crate
  content: Write crates/zid-prove proof client with all suites
  status: pending
- id: scripts
  content: Add scripts/prove-zid-server.sh and scripts/prove-local.sh
  status: pending
- id: run
  content: Run against local prod-like server with throwaway Postgres; fmt, clippy, test
  status: pending
- id: ship
  content: Ship via merge queue; post capability map; report
  status: pending
---

# zid-server capability map and end-to-end proof

Map every zid-server endpoint and flow, and add a repeatable proof client plus a local harness that runs it against a throwaway Postgres-backed prod-mode server.

## Todos

- [ ] Write crates/zid-prove proof client with all suites
- [ ] Add scripts/prove-zid-server.sh and scripts/prove-local.sh
- [ ] Run against local prod-like server with throwaway Postgres; fmt, clippy, test
- [ ] Ship via merge queue; post capability map; report

<!-- end of generated header: edit below -->

## Approach

The core flows need client-side cryptography (ML-DSA-87 identity and machine keys, OPAQUE for email/password, EIP-191 for wallets, Ed25519 JWT verification), so a curl script cannot exercise them. The proof is a small Rust binary crate `crates/zid-prove` that talks HTTP only, wrapped by shell scripts under `scripts/`.

## Pieces

- `crates/zid-prove`: proof client. Takes the base URL as argument or `ZID_BASE_URL`, optional `CRON_SECRET`. Runs suites (public/health, self-custody keys, sessions/tokens, machines, email managed sign-up and login, account linking, wallet, OAuth config probe, namespaces, recovery) and prints PASS/FAIL/SKIP per step plus a summary; exits non-zero on any FAIL. All created data is labelled `zauth-proof TEST DATA <run-id>`, emails use `@example.com`.
- `scripts/prove-zid-server.sh <base-url>`: builds and runs the proof client.
- `scripts/prove-local.sh`: starts a throwaway Postgres container and a release `zid-server` built like `Dockerfile.vercel` (no rocksdb, `RUN_MODE=prod`, random `SERVICE_MASTER_KEY`, `INTEGRATIONS_ENABLED=false`, `CRON_SECRET`), runs the proof, tears everything down.

## Decisions

- Separate crate rather than a zid-client subcommand, so the proof stays non-interactive and never writes credentials to disk.
- Freeze/unfreeze/rotation ceremonies are not exercised (freeze would lock the test identity; unfreeze signs a server-assigned timestamp). They are listed in the capability map instead.
- Server bugs found are reported, not fixed in this task.
