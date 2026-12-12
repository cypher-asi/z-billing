---
name: Rename legacy_pro to og_pro
overview: Rename the optional, never-sold Pro plan's Stripe metadata value from legacy_pro to og_pro and its fallback name from Legacy Pro to OG Pro across code, tests and docs.
created_at: 2026-12-12T03:33:54Z
author: a3664b981045d01cea518259e73db20744b6cd5203842da83907994ac8af6e32
model: claude/claude-opus-5-5
machine: aura-rus869-a366
todos:
- id: code
  content: Rename key and name in settings.rs, plans.rs comment and tests
  status: pending
- id: docs
  content: Update docs/configuration.md with the rename and a Decisions note
  status: pending
- id: check
  content: Run tests and full CI check, then ship
  status: pending
---

# Rename legacy_pro to og_pro

Rename the optional, never-sold Pro plan's Stripe metadata value from legacy_pro to og_pro and its fallback name from Legacy Pro to OG Pro across code, tests and docs.

## Todos

- [ ] Rename key and name in settings.rs, plans.rs comment and tests
- [ ] Update docs/configuration.md with the rename and a Decisions note
- [ ] Run tests and full CI check, then ship

<!-- end of generated header: edit below -->

## Change

- `crates/z-billing-service/src/settings.rs`: the `STRIPE_PLANS` entry becomes `key: "og_pro", name: "OG Pro"`; doc comment and the pinned test follow.
- `crates/z-billing-service/src/stripe/plans.rs`: doc comment on `log`.
- Tests: `src/stripe/plans/tests.rs`, `tests/operator_console.rs`, `tests/stripe_plan_lookup.rs` use `og_pro` / `OG Pro`.
- `docs/configuration.md`: table, log example, webhook section and Decisions, plus a Decisions note recording the rename and that the fallback name also became OG Pro.

Nothing argues against renaming the fallback name: the docs record no live product tagged or named Legacy Pro (untagged, optional), so no live subscriber mapping changes.

## Checks

`cargo test -p z-billing-service` and `bash scripts/ci-check.sh build test postgres`, then `git_ship`.
