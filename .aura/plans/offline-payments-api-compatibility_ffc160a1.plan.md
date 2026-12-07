---
name: Offline payments API compatibility
overview: Use the pinned Node source as the contract and keep the existing Rust routes available. Exercise authorization, ledger invariants and replay with local fixtures before queueing each phase.
created_at: 2026-12-07T15:35:49Z
author: 3870f64589be2e0ca39776334d2234a2473074313cefe1ecd2f8fe59f4e01f2d
model: chatgpt/gpt-6.2-astra
machine: aura-rus649-3870
todos:
- id: ref
  content: Verify source and inventory endpoints.
  status: pending
- id: implement
  content: Implement identity, persistence and endpoint groups in independently reviewable changes.
  status: pending
- id: verify
  content: Run offline contract tests and report compatibility by group.
  status: pending
---

# Offline payments API compatibility

Use the pinned Node source as the contract and keep the existing Rust routes available. Exercise authorization, ledger invariants and replay with local fixtures before queueing each phase.

## Todos

- [ ] Verify source and inventory endpoints.
- [ ] Implement identity, persistence and endpoint groups in independently reviewable changes.
- [ ] Run offline contract tests and report compatibility by group.

<!-- end of generated header: edit below -->

## Contract and phases
Inventory mounted paths, auth, payloads, response envelopes and side effects from the archive without vendoring it. Separate shared identity and persistence from feature-specific handlers. Keep external integrations disabled unless configured and substitute local fixtures in tests.

## Verification
Exercise public and denied paths, ownership, range checks and duplicate operations. Record externally dependent behavior not demonstrated by offline tests and any intentional safety differences.
