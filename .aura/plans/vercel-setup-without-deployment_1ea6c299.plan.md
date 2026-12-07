---
name: Vercel setup without deployment
overview: Verify the existing CLI and configure only user-level guidance and connectivity supported by Aura. No Vercel project or repository integration is needed.
created_at: 2026-12-07T16:38:59Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: identity
  content: Ran the noninteractive identity check; a local CLI error prevented verification, and npm denied the update.
  status: completed
- id: guidance
  content: Checked plugin and skills compatibility; neither installer lists Aura, so no guidance was installed.
  status: completed
- id: mcp
  content: Verified Vercel rejects Aura as an MCP client; no registration or authenticated tools were used.
  status: completed
---

# Vercel setup without deployment

Verify the existing CLI and configure only user-level guidance and connectivity supported by Aura. No Vercel project or repository integration is needed.

## Todos

- [x] Ran the noninteractive identity check; a local CLI error prevented verification, and npm denied the update.
- [x] Checked plugin and skills compatibility; neither installer lists Aura, so no guidance was installed.
- [x] Verified Vercel rejects Aura as an MCP client; no registration or authenticated tools were used.

<!-- end of generated header: edit below -->

## CLI and account
The official onboarding guide was fetched and `vercel --version` returned 63.1.2. Run the read-only `vercel whoami` outside the checkout in noninteractive mode. If sign-in is required, direct the user to `vercel login` and its official browser prompt; do not request credentials.

## Agent configuration
Check Aura’s supported user-level guidance and MCP configuration. Use the official plugin or standalone skills, not both, and only install for a confirmed compatible client. Inspect existing registrations without displaying secrets. Use only `https://mcp.vercel.com`, with human confirmation for mutations. Verify documentation search and read-only `list_teams` if authorized; otherwise report the precise blocker.

## Scope
Do not link a project, inspect private source, deploy, publish, push repository changes, change plans, or touch Render or routing. Report verified results separately from remaining user actions.

**Superseding note:** This plan is a historical record. For the current preview target, connection status, and operator checks, see [Vercel Rust preview](../../docs/vercel-rust-preview.md).
