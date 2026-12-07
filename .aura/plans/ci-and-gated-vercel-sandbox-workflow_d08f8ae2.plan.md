---
name: CI and gated Vercel sandbox workflow
overview: Add one GitHub Actions workflow to cypher-asi/zpay. It runs the locked workspace build, the tests and the bridge smoke test on PRs into main and pushes to main. A second job deploys a Vercel sandbox Preview of the exact main commit that passed CI, but a hard-coded false guard keeps it off. The workflow lands on main through the merge queue.
created_at: 2026-12-07T19:39:53Z
author: b104afa7df235a3e0d876a203ae0e5bfc8825bbe6b3f7e0d5fc6213f344cfc29
machine: local
todos:
- id: branch
  content: Start task branch with git_start_task
  status: pending
- id: workflow
  content: Write .github/workflows/ci.yml with ci job and disabled deploy job, actions pinned by SHA
  status: pending
- id: docs
  content: Add GitHub Actions section to docs/vercel-rust-preview.md
  status: pending
- id: verify
  content: Run locked build, tests, bridge build and smoke test locally; validate YAML
  status: pending
- id: ship
  content: git_ship to main and watch queue PR and Actions run
  status: pending
- id: confirm
  content: Confirm landed SHA on origin/main and first main Actions run result
  status: pending
---

# CI and gated Vercel sandbox workflow

Add one GitHub Actions workflow to cypher-asi/zpay. It runs the locked workspace build, the tests and the bridge smoke test on PRs into main and pushes to main. A second job deploys a Vercel sandbox Preview of the exact main commit that passed CI, but a hard-coded false guard keeps it off. The workflow lands on main through the merge queue.

## Todos

- [ ] Start task branch with git_start_task
- [ ] Write .github/workflows/ci.yml with ci job and disabled deploy job, actions pinned by SHA
- [ ] Add GitHub Actions section to docs/vercel-rust-preview.md
- [ ] Run locked build, tests, bridge build and smoke test locally; validate YAML
- [ ] git_ship to main and watch queue PR and Actions run
- [ ] Confirm landed SHA on origin/main and first main Actions run result

<!-- end of generated header: edit below -->

## What exists today

I found none of ENG75's earlier work. Commit `5d48480` does not exist locally, and no local or remote branch has ever had a `.github/` folder. I'll write the workflow from scratch. The repo is `cypher-asi/zpay`. It is public, its default branch is `main`, and Actions is enabled for all actions.

The GitHub environment `zpay-vercel-production-env` exists. It holds three secrets: `VERCEL_TOKEN`, `VERCEL_ORG_ID` and `VERCEL_PROJECT_ID`. It has **no protection rules and no deployment branch policy**, so it isn't limited to `main`. I'll flag this in the report as a step for the user. I won't change any repository or environment settings.

These repo facts shape the workflow:
- The workspace sets MSRV 1.75, but the lockfile needs a newer Cargo, so CI uses stable Rust.
- A `--workspace` build turns on `z-billing-store`'s default `rocksdb-backend` feature. That builds `librocksdb-sys`, which needs clang/libclang and a C++ toolchain. `.cargo/config.toml` already injects `-include cstdint` for x86_64 Linux.
- The bridge smoke test is `scripts/test-vercel-bridge.py`. It is executable, starts with `#!/usr/bin/python3 -I`, needs Python 3.11 or newer for `tomllib`, and resets `PATH` to `/usr/bin:/bin`. It needs `/usr/bin/pg_config`, whose `--bindir` must contain `initdb`, `postgres` and `psql`, plus `ss` and a non-root user. It runs `target/debug/billing`, built with `-p z-billing-vercel --bin billing`. Ubuntu 24.04 runners meet all of this: Python 3.12, the `runner` user, and iproute2.
- The local `gh` token has the `workflow` scope, which pushing a workflow file requires. Missing that scope may be why the earlier push failed.

## The workflow: `.github/workflows/ci.yml`

The workflow runs on `pull_request` into `main` and on `push` to `main`. It is not `pull_request_target`, so fork PRs never get secrets. Workflow-level `permissions` is `contents: read`. A concurrency group per ref cancels superseded PR runs but never main runs.

**Job `ci` (Build and test)** runs on `ubuntu-24.04` with a 60-minute timeout. It has no `environment` and uses no secrets. Its steps:
- Check out the code with `persist-credentials: false`.
- Install system packages with apt: `build-essential clang libclang-dev pkg-config postgresql libpq-dev iproute2`.
- Check that `/usr/bin/pg_config --bindir` contains `initdb`. If it doesn't, install `postgresql-server-dev-<N>` for the newest server under `/usr/lib/postgresql`, so the wrapper `pg_config` resolves to that server, then check again and fail with a clear message if it still doesn't.
- Set up stable Rust (`dtolnay/rust-toolchain`) and `Swatinem/rust-cache`.
- Run `cargo build --workspace --all-targets --locked`.
- Run `cargo test --workspace --locked`. Tests that need Stripe, live servers or PostgreSQL are already `#[ignore]`.
- Rebuild the bridge on its own with `cargo build --locked -p z-billing-vercel --bin billing`. The workspace build unifies features, so this keeps `target/debug/billing` the per-package binary the script documents.
- Run `scripts/test-vercel-bridge.py` with no secrets or database settings. The script clears its own environment.

I'll pin third-party actions to full commit SHAs with a version comment, resolved with `git ls-remote` on their release tags.

**Job `deploy-sandbox-preview`** has `needs: ci` and this condition:

```yaml
if: ${{ false && github.event_name == 'push' && github.ref == 'refs/heads/main' && github.repository == 'cypher-asi/zpay' }}
```

The leading literal `false` is the off switch. The `env` context can't be read in a job-level `if`, so a literal is the reliable choice. While it is false, the job is skipped on every event. A skipped job never resolves its environment or secrets, so landing the workflow deploys nothing. Once enabled, the job is designed as follows:
- It uses `environment: zpay-vercel-production-env`, has its own `permissions: contents: read`, a non-cancelling concurrency group `vercel-sandbox-preview`, and a 30-minute timeout.
- A first step fails unless the event is a push to `refs/heads/main`. This is a second guard behind the `if`.
- Checkout uses `ref: ${{ github.sha }}` with `persist-credentials: false`. Because of `needs: ci` in the same push run, that is exactly the commit CI just passed.
- It installs a pinned Vercel CLI with `npm install --global vercel@<version>`. The version is checked with `npm view vercel version` during the build.
- It runs `vercel deploy --yes --target=preview --token "$VERCEL_TOKEN" --meta githubCommitSha=$GITHUB_SHA`, with `VERCEL_ORG_ID` and `VERCEL_PROJECT_ID` taken from environment secrets. It deploys a Preview, never with `--prod`, and Vercel builds remotely with its Rust runtime. A local `vercel build` would need `cargo-zigbuild`, per `docs/vercel-rust-preview.md`. `vercel.json`'s `git.deploymentEnabled: false` stays untouched.

A comment above the guard explains the off switch. It says that enabling it is a separate reviewed change, made only after the user confirms the environment holds sandbox-only credentials, and that the environment should first be limited to `main`.

## Docs

`docs/vercel-rust-preview.md` gets a short "GitHub Actions" section covering what CI runs, the disabled deploy job and its guard, the three secret names, and the steps to enable it. Those steps are: confirm the secrets are sandbox-only, add a deployment branch policy limited to `main` (and optionally required reviewers), then flip `false` in a reviewed PR. The repo has no `changelog.d/`, so there is no changelog entry.

## Verify, ship, confirm

- Locally, run `cargo build --workspace --all-targets --locked`, `cargo test --workspace --locked`, the per-package bridge build and the smoke script to make sure CI will be green. Also parse the YAML, using `python3 -c 'import yaml…'` if available, or `npx --yes @action-validator/cli` / actionlint through `go run` if one is reachable. If a local check fails for a reason unrelated to the runner, report it, not hide it.
- Call `git_start_task` ("ci-vercel-sandbox-workflow"), then `git_ship` with target `main`.
- Watch the queue's PR and the Actions run on it with `gh pr checks` and `gh run list --repo cypher-asi/zpay --workflow ci.yml`. If the run fails only because of a runner difference, such as the pg_config path, fix it on the same branch and ship again.
- After it merges, find the landed SHA on `origin/main` and the first `push` run on `main`. Report the SHA, the run's result and link, and that the deploy job was skipped.
- If the push fails on auth, report the exact error once and stop.

## What could go wrong

- The merge queue's own build has failed before on `librocksdb-sys`. The workflow can't fix the queue's host, so if the queue fails I'll read its error and fix it on the branch when the fix is in the repo.
- A same-repo PR branch could edit the workflow to reference the environment. Only a deployment branch policy on the environment prevents that, and only the user can set it. The report names this.
