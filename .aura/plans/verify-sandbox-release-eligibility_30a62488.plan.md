---
name: Verify sandbox release eligibility
overview: Release only the tested revision through the protected production workflow, and only if all safety gates can be verified.
created_at: 2026-12-08T18:33:41Z
author: 274ba0384c0f3ab704587afdb359a6e8500c4642ecb5f6febf7613eb2cbcf2cc
model: chatgpt/gpt-6.2-astra
machine: aura-eng121-274b
todos:
- id: source
  content: Confirm exact release provenance.
  status: pending
- id: controls
  content: Check safety prerequisites and approved release eligibility.
  status: pending
- id: report
  content: Verify public endpoints without billing or writes and report.
  status: pending
---

# Verify sandbox release eligibility

Release only the tested revision through the protected production workflow, and only if all safety gates can be verified.

## Todos

- [ ] Confirm exact release provenance.
- [ ] Check safety prerequisites and approved release eligibility.
- [ ] Verify public endpoints without billing or writes and report.

<!-- end of generated header: edit below -->

## Release decision
Compare the tested revision with protected main. Confirm environment isolation, operator controls and a known-good rollback target before release. If a prerequisite fails, leave production unchanged and report the blocker with read-only public health evidence.
