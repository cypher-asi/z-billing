---
name: Make Vercel build zid-server from its Dockerfile
overview: Vercel ignored the beta `services` block and ran its Rust preset (`cargo build` in its own image). Switch to the documented single-container path so the build always runs inside our Dockerfile.
created_at: 2026-12-08T23:46:25Z
author: 3c316cae1db4f6cafaf2f3b4f65032c94ba374200dac2074576f2487ab270293
model: claude/claude-opus-5-5
machine: aura-rus730-3c31
todos:
- id: move-dockerfile
  content: Move Dockerfile to root Dockerfile.vercel and update its comments
  status: pending
- id: vercel-json
  content: Rewrite vercel.json to framework container + crons; add .vercelignore
  status: pending
- id: deps
  content: Check zid-server native build deps on main and RUS728's branch
  status: pending
- id: verify
  content: Validate vercel.json against schema, docker build sanity, ship
  status: pending
---

# Make Vercel build zid-server from its Dockerfile

Vercel ignored the beta `services` block and ran its Rust preset (`cargo build` in its own image). Switch to the documented single-container path so the build always runs inside our Dockerfile.

## Todos

- [ ] Move Dockerfile to root Dockerfile.vercel and update its comments
- [ ] Rewrite vercel.json to framework container + crons; add .vercelignore
- [ ] Check zid-server native build deps on main and RUS728's branch
- [ ] Validate vercel.json against schema, docker build sanity, ship

<!-- end of generated header: edit below -->

## Cause

`vercel.json` declares zid-server as a beta `services` entry with `runtime: "container"`. Vercel's own resolver (`@vercel/fs-detectors`) turns that config into `@vercel/container`, so the services block was never applied. The two likely reasons: the project's Framework Preset is Rust or Axum, which wins and runs `@vercel/rust` (`cargo build` in Amazon Linux, no libclang), or the Root Directory points at `crates/zid-server`, so the root `vercel.json` is never read.

## Fix in the repo

- Move `crates/zid-server/Dockerfile` to the repo root as `Dockerfile.vercel`. Vercel's Container preset looks for this filename first, and it takes precedence over a detected framework. The build context stays the workspace root.
- Rewrite `vercel.json` to the documented Container path: top-level `"framework": "container"`, which overrides the dashboard preset, plus the existing cron. The `services` block and the catch-all rewrite are removed, because the Container preset routes all traffic to the image.
- Add a `.vercelignore` that excludes `target/` and local state so CLI deploys do not upload build output.

## Dependency check

Ask RUS728 whether zid-server's tree loses rocksdb and librocksdb-sys with Neon. Run `cargo tree` for native build dependencies (bindgen, clang-sys, cc, openssl-sys, pkg-config) on main and on its branch. These only matter inside the Docker builder, which already has clang, cmake, pkg-config and libssl-dev.

## User actions

In Vercel Project Settings, Root Directory must be empty (the repo root), and Build and Install Command overrides must be off. Redeploy once this change and the Neon change land.
