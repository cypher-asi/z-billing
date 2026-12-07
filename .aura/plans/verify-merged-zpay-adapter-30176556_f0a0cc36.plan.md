---
name: Verify merged zpay adapter 30176556
overview: Remote main matches the q20 merge commit. Verify its offline Vercel package and the signed webhook behavior of the executable produced by that build.
created_at: 2026-12-07T18:12:20Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: build
  content: Ran the exact q20 offline build; @vercel/rust failed reading build.target before emitting a function.
  status: completed
- id: test
  content: No executable emitted; signed, modified and replayed requests cannot be tested against the package.
  status: cancelled
- id: report
  content: Report SHA-specific results and hosted-ingress limits to review.
  status: completed
---

# Verify merged zpay adapter 30176556

Remote main matches the q20 merge commit. Verify its offline Vercel package and the signed webhook behavior of the executable produced by that build.

## Todos

- [x] Ran the exact q20 offline build; @vercel/rust failed reading build.target before emitting a function.
- [-] No executable emitted; signed, modified and replayed requests cannot be tested against the package.
- [x] Report SHA-specific results and hosted-ingress limits to review.

<!-- end of generated header: edit below -->

## Build the exact merge
`git ls-remote` confirmed `301765567c2a51d698db43a252dd83011a188dfc` on `main`. Export its Cargo manifests, `.cargo/config.toml`, crates, `api`, `vercel.json`, static directory and harness into a fresh scratch tree. Use synthetic local project settings, a clean home, cached dependencies and network-denied native `vercel build`. Inspect the emitted route, static output, function config and executable mapping. Do not reuse an earlier build output.

## Exercise the package
Point the harness’s expected `target/debug/billing` at the mapped executable and verify file identity. Run `scripts/test-vercel-bridge.py` with a cleared environment, synthetic credentials, a disposable socket-only PostgreSQL cluster and the scheduler disabled. Report the signed response, one-byte modification rejection, replay receipt count and any failed assertion to REV80 and COO9. Remove temporary artifacts; do not deploy or contact hosted ingress.
