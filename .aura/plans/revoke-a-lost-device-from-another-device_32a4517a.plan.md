---
name: Revoke a lost device from another device
overview: Authorize machine revocation by the caller's identity instead of the calling machine id, so any device of an identity can revoke any other of its devices, and stop revoked machines from refreshing sessions.
created_at: 2026-12-09T02:01:49Z
author: 88ae710df19981bc220a55e4ec6039d7d1fb07c37dd52d18544f25c021bf2f3f
model: claude/claude-opus-5-5
machine: aura-rus738-88ae
todos:
- id: core
  content: Fix permission check in identity-core and handler
  status: pending
- id: refresh
  content: Reject refresh for revoked machines
  status: pending
- id: tests
  content: Add tests and run fmt, clippy, tests
  status: pending
- id: ship
  content: Ship through merge queue
  status: pending
---

# Revoke a lost device from another device

Authorize machine revocation by the caller's identity instead of the calling machine id, so any device of an identity can revoke any other of its devices, and stop revoked machines from refreshing sessions.

## Todos

- [ ] Fix permission check in identity-core and handler
- [ ] Reject refresh for revoked machines
- [ ] Add tests and run fmt, clippy, tests
- [ ] Ship through merge queue

<!-- end of generated header: edit below -->

## Cause

`DELETE /v1/machines/:id` passes the caller's machine id as `revoked_by`; `validate_revocation_permission` accepts it only when it equals the target's identity id or the target's own machine id. So only the device itself can revoke itself.

## Changes

- `zid-identity-core`: `revoke_machine_key`'s second argument becomes the requesting identity id (`requested_by`). The check is a strict `machine.identity_id == requested_by`; the machine-id comparison goes (machine ids are client-chosen, so comparing them to identity ids is a confusion hazard). The ownership check runs before the already-revoked check so another identity learns nothing about the machine.
- A machine of another identity returns `MachineNotFound`, mapped to 404 like an unknown id, so machine ids cannot be probed. This replaces today's `Other` error that surfaced as a 500.
- `zid-server` handler passes `auth.claims.identity_id()`.
- Sessions: introspection already rejects every token of a revoked machine, so all API access from it ends at once. But `refresh_session` never checked the machine, so a revoked device could keep minting signed JWTs that JWKS-only verifiers accept. Refresh now fails with `MachineRevoked` for a revoked machine.

## Tests

- identity-core: revoke another own device (ok, then revoked), revoke self (ok), revoke another identity's device (MachineNotFound, target untouched), another identity on an already revoked machine still gets MachineNotFound.
- sessions: refresh after machine revocation fails with `MachineRevoked`.
