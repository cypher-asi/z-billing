---
name: Rename service key setting to ZPAY_API_KEY
overview: The service reads its service-to-service key from `ZPAY_API_KEY`, falling back to the deprecated `SERVICE_API_KEY`; the live test, the production inspection script and current docs follow.
created_at: 2026-12-08T16:23:42Z
author: 14425b565bd3b692203db921dac3769eef9810d59e547039e1eaccb8639151ca
model: claude/claude-fable-5-2
machine: aura-rus710-1442
todos:
- id: config
  content: Read ZPAY_API_KEY with SERVICE_API_KEY fallback in config.rs, with tests
  status: pending
- id: live-test
  content: Live test reads ZPAY_API_KEY with Z_BILLING_SERVICE_KEY fallback
  status: pending
- id: script
  content: Inspection script and its test accept either name
  status: pending
- id: docs
  content: Update README, vercel doc, one-line spec note
  status: pending
- id: ship
  content: Run checks and ship
  status: pending
---

# Rename service key setting to ZPAY_API_KEY

The service reads its service-to-service key from `ZPAY_API_KEY`, falling back to the deprecated `SERVICE_API_KEY`; the live test, the production inspection script and current docs follow.

## Todos

- [ ] Read ZPAY_API_KEY with SERVICE_API_KEY fallback in config.rs, with tests
- [ ] Live test reads ZPAY_API_KEY with Z_BILLING_SERVICE_KEY fallback
- [ ] Inspection script and its test accept either name
- [ ] Update README, vercel doc, one-line spec note
- [ ] Run checks and ship

<!-- end of generated header: edit below -->

## Service config

`crates/z-billing-service/src/config.rs` gets a small private function that picks the first non-empty of two optional values. `ServiceConfig::from_env` calls it with `std::env::var("ZPAY_API_KEY")` first and `std::env::var("SERVICE_API_KEY")` second. The literal `env::var("…")` calls stay, because `scripts/inspect-vercel-production.py` finds the settings the code reads by that pattern. The `service_api_key` field and `ServiceAuth` are not changed, so the header and the 401 cases stay as they are.

## Tests

- Unit tests in `config.rs` cover precedence, fallback and empty-as-unset on the pure function.
- A new integration test file `tests/service_key_env.rs` (its own process, one test) sets the real environment variables and checks `ServiceConfig::from_env`, so swapped names would fail.
- `tests/live_api.rs` reads the key through one helper: `ZPAY_API_KEY`, then `Z_BILLING_SERVICE_KEY`, then the dummy value.

## Inspection script

`scripts/inspect-vercel-production.py` checks `SERVICE_API_KEY` by name in two places. Both accept either name, so a production project that only has the old name is not reported as missing the key. `scripts/test-inspect-vercel-production.py` is updated to match. No workflow sets either test name.

## Docs

`README.md` and `docs/vercel-rust-preview.md` name `ZPAY_API_KEY` and mention `SERVICE_API_KEY` as a deprecated fallback. `docs/spec/v0.1.0/08-authentication.md` gets a one-line note under its variable table; its content stays.

## Decisions

- The repo has no `changelog.d/`, so no changelog entry is written.
- `INTERNAL_SERVICE_TOKEN` fallbacks and `ADMIN_API_KEY` are untouched.
