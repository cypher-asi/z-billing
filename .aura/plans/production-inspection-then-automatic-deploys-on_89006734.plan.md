---
name: Production inspection, then automatic deploys on main
overview: Land a read-only, manually dispatched workflow that reports the Vercel project's deployments, settings and the production database's applied migrations, run it once from main and report. Then change ci.yml so every commit on main that passes CI is deployed to Vercel production by GitHub Actions, and verify the first automatic deploy.
created_at: 2026-12-08T01:42:10Z
author: f7055cd1064b15c50eca28ac822da315e7eca52c9d5c6e9b45b4ac0c7ded3800
machine: local
todos:
- id: inspect-script
  content: Write scripts/inspect-vercel-production.py (GET-only, scrubbed output)
  status: completed
  phase: 'Phase 1: Inspection'
- id: inspect-test
  content: Write scripts/test-inspect-vercel-production.py with a stub API and throwaway PostgreSQL; run it locally
  status: completed
  phase: 'Phase 1: Inspection'
- id: inspect-workflow
  content: Add .github/workflows/vercel-inspect.yml (self-test and inspect jobs)
  status: completed
  phase: 'Phase 1: Inspection'
- id: inspect-docs
  content: Document the inspection workflow in docs/vercel-rust-preview.md
  status: completed
  phase: 'Phase 1: Inspection'
- id: inspect-ship
  content: Ship phase 1 through the merge queue and confirm it is on main
  status: completed
  phase: 'Phase 1: Inspection'
- id: inspect-run
  content: Dispatch the inspection once from main, wait, and check the log for leaked values
  status: completed
  phase: 'Phase 1: Inspection'
- id: inspect-report
  content: Send COO9 the findings for the three questions, the 500 and the Preview database
  status: completed
  phase: 'Phase 1: Inspection'
- id: auto-ci
  content: 'Change ci.yml: deploy on push to main, release-gate job, promotion check'
  status: completed
  phase: 'Phase 2: Automatic deploys'
- id: auto-postgres
  content: Make postgres-tests.yml reusable and call it from ci.yml as a deploy prerequisite
  status: completed
  phase: 'Phase 2: Automatic deploys'
- id: auto-docs
  content: Rewrite the release sections of docs/vercel-rust-preview.md and fix stale 'manual' comments
  status: completed
  phase: 'Phase 2: Automatic deploys'
- id: auto-gate
  content: 'Apply the gate: hold phase 2 if migrations are missing or a secret fails, else ship it'
  status: completed
  phase: 'Phase 2: Automatic deploys'
- id: auto-verify
  content: Watch the first automatic deploy, read its state and commit, call /health, and report
  status: in_progress
  phase: 'Phase 2: Automatic deploys'
- id: inspect-fix
  content: Fix the inspection script (restricted-token wording, old binary's startup stages, deployment env check), land it and dispatch once more
  status: completed
---

# Production inspection, then automatic deploys on main

Land a read-only, manually dispatched workflow that reports the Vercel project's deployments, settings and the production database's applied migrations, run it once from main and report. Then change ci.yml so every commit on main that passes CI is deployed to Vercel production by GitHub Actions, and verify the first automatic deploy.

## Todos

- [x] Write scripts/inspect-vercel-production.py (GET-only, scrubbed output)
- [x] Write scripts/test-inspect-vercel-production.py with a stub API and throwaway PostgreSQL; run it locally
- [x] Add .github/workflows/vercel-inspect.yml (self-test and inspect jobs)
- [x] Document the inspection workflow in docs/vercel-rust-preview.md
- [x] Ship phase 1 through the merge queue and confirm it is on main
- [x] Dispatch the inspection once from main, wait, and check the log for leaked values
- [x] Send COO9 the findings for the three questions, the 500 and the Preview database
- [x] Change ci.yml: deploy on push to main, release-gate job, promotion check
- [x] Make postgres-tests.yml reusable and call it from ci.yml as a deploy prerequisite
- [x] Rewrite the release sections of docs/vercel-rust-preview.md and fix stale 'manual' comments
- [x] Apply the gate: hold phase 2 if migrations are missing or a secret fails, else ship it
- [~] Watch the first automatic deploy, read its state and commit, call /health, and report
- [x] Fix the inspection script (restricted-token wording, old binary's startup stages, deployment env check), land it and dispatch once more

<!-- end of generated header: edit below -->

## Where things stand

`main` is at `1c9b3ab`. Production deploys exist only as the manual `deploy-production` job in `.github/workflows/ci.yml`, which has never run. `GET https://zpay.zero.tech/health` answers HTTP 500 with `x-vercel-error: FUNCTION_INVOCATION_FAILED` (checked again while planning), so the domain is served by Vercel and some function crashes when invoked.

Three facts from the read-only checks shape the design:

- The repository is **public**, so workflow logs and run summaries are public. The inspection prints only an allowlist of fields, never a raw API response.
- The environment `zpay-vercel-production-env` has one protection rule, the branch policy `main`. It has no required reviewers and no wait timer, so nothing will hold a dispatched inspection or an automatic deploy.
- Vercel's project response carries values that must not be printed (environment variable values, deploy hook URLs, protection bypass secrets), and a variable stored as Secret (formerly Sensitive) is write-only: the API cannot return its value. If `DATABASE_URL` is stored that way, the migration question cannot be answered through this token, and the report will say so.

The work is two phases on two branches. Phase 2 starts only after the inspection run has been read and its findings sent to COO9.

## Phase 1: the inspection workflow

**`scripts/inspect-vercel-production.py`** is a standard-library Python script, in the style of `scripts/test-postgres.py`. It talks to `https://api.vercel.com` with GET requests only; its HTTP helper has no way to send another method. It never prints a response body. Every line it writes goes through a scrubber that removes the token, the two IDs, the database URL and each of its parts, on top of GitHub's own secret masking. It writes the same Markdown report to stdout and to `$GITHUB_STEP_SUMMARY`.

It reads, in this order:

- **Credentials.** `GET /v2/user` tests `VERCEL_TOKEN`; `GET /v2/teams/{id}` tests `VERCEL_ORG_ID` (or compares it with the user ID when it is not a `team_` ID); `GET /v9/projects/{id}` tests `VERCEL_PROJECT_ID`. A failure names the secret and the HTTP status and error code, then stops.
- **Project settings.** Name, Root Directory, framework, build overrides, Ignored Build Step command, the Git link (provider, owner/repo, production branch), `gitProviderOptions.createDeployments`, whether deploy hooks exist (count only), whether production domains are auto-assigned, deployment protection, and whether the host of `VERCEL_PRODUCTION_URL` is a verified domain of the project. From Root Directory and the link it states whether the root `vercel.json`, and so `git.deploymentEnabled: false`, is the file Vercel reads.
- **Deployments.** The last 20 Production deployments and the last 20 of any target from `GET /v7/deployments`: ID, target, state, source (git or cli), commit SHA, branch and creation time. No deployment URLs, since an old deployment's URL would let anyone call pre-fix code. It marks the newest Git-sourced deployment, which shows empirically when Vercel's own deploys stopped.
- **What serves the domain.** `GET /v4/aliases/{host}` gives the deployment behind `zpay.zero.tech`, or shows that the domain is not on this project. The script then calls `/health` itself and records the status and `x-vercel-error`.
- **Why it fails.** It opens the deployment's runtime log stream for about 20 seconds around that `/health` call. Log lines are never printed; each is matched against known signatures (no `DATABASE_URL`, cannot reach PostgreSQL and the kind of failure, missing glibc version, panic location, missing library) and only the label is reported. Unmatched lines are counted.
- **Environment variables.** For the names the service reads (from `crates/z-billing-service/src/config.rs`), whether each exists for Production, its type and targets; other variables are only counted. For `DATABASE_URL` it also reports whether Preview uses the same database, compared in memory and printed as yes or no.
- **Migrations.** It reads the decrypted Production `DATABASE_URL` through `GET /v1/projects/{id}/env/{envId}`, keeps it in memory only, and runs `psql` with one statement batch: `BEGIN TRANSACTION READ ONLY`, a 15 second statement timeout, `SELECT version, success, checksum FROM _sqlx_migrations`, `ROLLBACK`. It compares the result with the files in `crates/z-billing-store/migrations` (versions 1-7, 9-12, 14-16) and with each file's SHA-384. `psql`'s stderr is never printed; a failure is reported as a class (authentication, DNS, timeout, TLS, table missing).

The script exits non-zero when a credential fails, a section cannot be read, or a migration is missing or failed, so the run's colour matches the verdict.

**`scripts/test-inspect-vercel-production.py`** runs the script against a loopback stub of the Vercel API and a throwaway PostgreSQL cluster on a private socket, as `scripts/test-vercel-bridge.py` does. The script accepts another API base only when it is a loopback address. The test asserts the report for a healthy project, for each wrong secret, for a Secret-type `DATABASE_URL` and for a missing migration, that the stub saw only GET requests, and that no canary secret planted in the stub's responses appears in any output.

**`.github/workflows/vercel-inspect.yml`** has two jobs:

- `self-test` runs the test above with no secrets. It runs on a manual dispatch and on pull requests that touch these three files, which also proves the workflow file parses before it reaches `main`.
- `inspect` needs `self-test` and runs only for `workflow_dispatch` on `refs/heads/main` in `cypher-asi/zpay`. It uses the environment with `deployment: false`, so GitHub records no deployment for a run that deploys nothing. Permissions are `contents: read`; actions are pinned to the SHAs `ci.yml` already uses. It uploads no artifact.

`docs/vercel-rust-preview.md` gets a section on the workflow: what it reads, what it never prints, and how to run it (`gh workflow run vercel-inspect.yml --repo cypher-asi/zpay --ref main`).

After the merge queue lands it, I dispatch it once from `main` with the local `gh`, wait for it, then download the full log and check it for `postgres://`, `postgresql://`, database host patterns, `team_` and `prj_` IDs and token-shaped strings before quoting anything. The findings for the three questions, the 500 and the Preview database go to COO9 at once, before phase 2 starts.

## The gate between the phases

- If a migration is missing or failed, phase 2 is built and pushed as a checkpoint but **not** put in the merge queue. I report the gap and stop.
- If the database could not be read at all, phase 2 lands anyway, as COO9 instructed.
- If a Vercel secret does not work, or the project's Root Directory is not the repository root (the prebuilt deploy would fail), I report before landing.

## Phase 2: deploy every green commit on main

The route is GitHub Actions, by the user's decision. Vercel's Git deploys stay off and `vercel.json` is not touched.

Changes to `.github/workflows/ci.yml`:

- `deploy-production` runs for a push to `main` as well as for a manual dispatch. It still needs `ci` from the same run, so it deploys the exact output that run built and tested for that commit, and a red commit never reaches it.
- The PostgreSQL tests become part of the same run. `.github/workflows/postgres-tests.yml` changes its triggers to `workflow_call` and `ci.yml` calls it as a job that `deploy-production` also needs. Today it is a separate workflow, so a commit failing it could still deploy.
- A new job, `release-gate`, runs after the tests with no secrets and outside the deploy lock. On a push it checks that the commit is still the tip of `main`; if not, it sets `deploy=false` and the deploy job is skipped, not failed. On a dispatch it keeps today's checks (typed SHA equals the tested commit, which is the tip of `main`).
- `deploy-production` keeps `concurrency: vercel-production` without cancellation, so deploys never overlap. Inside the lock, the deploy step checks the tip once more on push runs and stops without deploying if `main` moved.
- After the deploy, a step confirms that the production domain now points at the new deployment, using the script's GET-only client, then the health check runs. Either failing makes the run red.
- The packaging and upload steps of `ci` run on pushes to `main` as well as on dispatches.

Why the gate sits outside the lock: GitHub keeps only one waiting job per concurrency group, and a newly queued job replaces the one waiting. Without the gate, a slow run for an older commit could replace the waiting run of the newest commit and then skip itself, leaving production behind. With it, only the commit that is the tip queues, so the newest wins.

`docs/vercel-rust-preview.md` is rewritten where it describes releases: the automatic model and the user's route decision, the manual re-release, what a skipped or cancelled run means, and recovery. Recovery covers Vercel Instant Rollback (after which new deploys do not take the domain until a deployment is promoted, which the new check reports as a red run) and reverting the commit through the merge queue. "Before the first release" becomes the standing requirements. The comments in `ci.yml` and `tests/vercel_config.rs` that say "manual" are corrected.

Landing this change is the first automatic deploy. I watch that run, read the deployment's state and commit through one more inspection dispatch, call `/health`, and report.

## Decisions

- **Manual release stays tip-only.** `workflow_dispatch` with `commit` releases or re-releases the current tip of `main`. Going back to an older commit is Instant Rollback or a revert, not a rebuild of an old commit.
- **A superseded commit is skipped.** When merges land close together, a commit that is no longer the tip when its tests finish is not deployed; the newest one is. Its run shows the deploy as skipped or cancelled, not red.
- **One deployment per commit holds for automatic runs.** Re-running a deploy job or dispatching by hand deliberately creates another deployment of the same commit; that is the re-release path.
- **No migration check inside the deploy job.** It would pull the production database URL onto the runner on every deploy. The doc states the rule instead: apply a migration to production before merging the change that needs it, and use the inspection workflow to confirm.
- **No environment changes.** Nothing in its protection, secrets or variable is touched.

## What could go wrong

- `deployment: false` is rejected by GitHub. The pull request's own run of the workflow would show that before merge; the fallback is the plain `environment:` form, which records a GitHub deployment entry for the inspection.
- The token cannot read runtime logs or decrypt `DATABASE_URL`. The report names the endpoint and status; I do not look for another route.
- The alias lookup behaves differently from the docs for a project domain. The inspection run shows the real behaviour before phase 2 relies on it; if it is unusable, the post-deploy check reads the deployment's own promotion state instead.
- The first automatic deploy fails its health check. The run is red, production was already answering 500, and I report the cause the logs show.
