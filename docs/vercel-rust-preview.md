# Vercel Rust preview

The repository-root billing adapter (`api/billing.rs`) is what production runs. Every commit that lands on `main` and passes CI is deployed to Vercel production by GitHub Actions; see [GitHub Actions](#github-actions). The sections before it record how the adapter was checked locally before any deploy.

## Connection status

Vercel CLI 63.1.2 was present, but `vercel whoami` failed locally with error 13. This did not establish whether the operator was signed in. The checkout has no local Vercel project or repository-link metadata. Remote project and Git connection status remain unknown: missing local metadata does not rule out an existing remote connection.

## Operator verification

When network access is authorized, run these read-only checks outside the checkout. There is no need to link the directory or deploy.

1. Run `vercel whoami` and confirm the expected account. If the local error persists, stop and record it rather than treating it as a sign-in failure. If the CLI explicitly requires sign-in, the operator can run `vercel login`, complete the official browser prompt, then retry `vercel whoami`. Login changes the local authentication state; it is not a read-only check. Do not share credentials or tokens.
2. Run `vercel teams ls` and identify the expected team slug. Run `vercel project ls --scope <team-slug>` (substitute the actual slug) and confirm the expected project is listed under that team.
3. In the Vercel dashboard, open that team's project and view **Settings → Git**. Compare the connected repository owner and name with the expected repository. A project listing alone does not verify a Git connection. If access is missing, report the connection as unverified; do not create a project, connect a repository, or change settings to complete the check.

## Runtime fit

The [official Vercel Rust runtime guide](https://vercel.com/docs/functions/runtimes/rust) describes a beta function bridge: a Cargo binary under `api/` hands requests to a handler through `vercel_runtime` v2. The root workspace now includes the `billing` function (`api/billing.rs`, package `z-billing-vercel`). It passes requests from the runtime to the billing Axum router. Its default member, `z-billing-service`, runs a long-lived Axum server that binds `LISTEN_ADDR` (default `0.0.0.0:8080`). A function invocation does not guarantee that the same process will serve the next request or continue background work after responding.

The service uses PostgreSQL, zpay's only database; it refuses to start without `DATABASE_URL`. The service's HTTP tests use the store's in-memory `MemoryStore` test double. PostgreSQL keeps billing state outside the process and does not require persistent local disk on the service host. The README requires `DATABASE_URL` and `ZPAY_API_KEY` (deprecated name: `SERVICE_API_KEY`) for the service and lists additional auth and provider settings. None are needed by the probe.

The adapter requires a pre-migrated PostgreSQL database: it does not run migrations on startup. Its pool is bounded at four connections per function instance, not four across all instances. It starts no background sync worker.

## Local billing adapter check

From the repository root, on Linux as a non-root user with PostgreSQL tools (`pg_config`) and `ss` available:

```sh
cargo build --offline --locked -p z-billing-vercel --bin billing
scripts/test-vercel-bridge.py
```

The script pre-migrates a temporary PostgreSQL cluster on a private Unix socket and exercises the loopback bridge with synthetic credentials. Recorded results:

| Request | Local result |
|---|---|
| `GET /health` | 200, `status: ok` |
| Unknown path | 404 |
| Authenticated `POST /internal/wilder-packs/run-scheduler` with scheduler disabled | 503, `SCHEDULER_DISABLED` |
| `POST /webhooks/stripe` with correctly signed fixture bytes | 200; one Stripe receipt |
| Same signature after changing body whitespace | 400, invalid signature; receipt unchanged |
| Replay of the original signed bytes | 200; still exactly one receipt |

**Avoid bare `cargo run`.** A separate, incidental run unexpectedly reached an existing local database and reported a migration mismatch. That run was not the isolated fixture test; the error does not establish that the existing database was untouched. Broader Clippy checks hit existing lints.

## Local root build results

| `vercel build` context | Recorded result |
|---|---|
| CLI 63.1.2: unlinked checkout, no project settings | Stopped with `BUILD_PROJECT_SETTINGS_REQUIRED`. |
| CLI 63.1.2: ordinary synthetic project settings, offline | Could not build: `cargo-zigbuild` was missing. |
| CLI 63.1.2: clean temporary build with isolated synthetic project settings and `VERCEL_BUILD_IMAGE=offline-native` | Passed using the cached native x86 Cargo toolchain. |
| CLI 68.7.0: `scripts/build-vercel-prebuilt.sh` (fixed project settings, cargo-zigbuild 0.24.1, zig 0.17.1) | Passed. `@vercel/rust` 33.0.0 ran `cargo zigbuild --target x86_64-unknown-linux-gnu --release`. |

The native build output contained the catch-all route (`/.*` to `/api/billing`) and the ELF executable referenced by the function configuration. The static output contained only `.gitkeep`. This verifies local packaging, not hosted ingress: whether the hosted rewrite delivers the original request URI to the billing router remains unverified.

## Production build (prebuilt)

Production deploys upload a finished build (`vercel deploy --prebuilt`) instead of source, so Vercel runs no build step. The build happens in GitHub Actions:

- `scripts/install-vercel-build-tools.sh <dir>` installs Vercel CLI 68.7.0 (npm) and cargo-zigbuild with zig (pip, hash-pinned in `scripts/vercel-build-tools.txt`) into one directory. `--cli-only` installs just the CLI.
- `scripts/build-vercel-prebuilt.sh` writes fixed project settings to `.vercel/project.json` (no framework, repository root, every build setting from `vercel.json`, placeholder IDs) and runs `vercel build --prod` with no Vercel token, no project link and no `vercel pull`. The function reads its settings (`DATABASE_URL` and the rest) at runtime, so no production environment variables are pulled onto the runner. It then copies the binary `@vercel/rust` references through `filePathMap` into `.vercel/output/functions/api/billing.func/executable`, so the upload is self-contained and does not depend on `.vercelignore` (which excludes `target/`). It fails unless the output targets production, routes `/.*` to `/api/billing`, holds an x86-64 ELF executable, has no static files besides `.gitkeep`, and needs no glibc newer than 2.34.
- `scripts/test-vercel-bridge.py .vercel/output/functions/api/billing.func/executable` runs the bridge smoke test against the exact bytes that would ship.

**Which commit is deployed.** `GET /health` reports the commit the running build was made from, next to its existing fields: `{"status":"ok","service":"z-billing","version":"0.1.0","commit":"<40-character SHA>"}`. `scripts/build-vercel-prebuilt.sh` compiles it in from `ZPAY_GIT_COMMIT` (default: the checked-out commit, so in CI the commit under test) and fails if the built executable does not contain it. Vercel does not run the build and does not need to expose its system variables; `VERCEL_GIT_COMMIT_SHA` is only a runtime fallback. Local `cargo` builds report `null`. Only a full hex SHA is ever reported, and a commit of this public repository is not a secret. To see what production serves:

```sh
curl -s https://zpay.zero.tech/health
```

`scripts/check-vercel-health.sh` prints the same commit after each release.

**glibc.** For local (prebuilt) builds `@vercel/rust` cross-compiles with `cargo zigbuild`, linking against zig's glibc stubs instead of the build host's glibc. Vercel builds Rust functions natively on Amazon Linux 2023 (glibc 2.34, per [the build image docs](https://vercel.com/docs/builds/build-image)), so its runtime runs binaries that need glibc 2.34; that is the limit the build script enforces. Recorded on an Ubuntu 24.04 host (glibc 2.39):

| Binary | Newest glibc symbol | In `amazonlinux:2023` (glibc 2.34) |
|---|---|---|
| `target/debug/billing` (host `cargo build`) | `GLIBC_2.39` | Fails to load: ``version `GLIBC_2.39' not found`` |
| Prebuilt `executable` (cargo-zigbuild) | `GLIBC_2.30` | Loads, then stops with `billing function requires DATABASE_URL` (expected without settings) |

The prebuilt executable also passed `scripts/test-vercel-bridge.py`. Not verified: the hosted runtime itself, which needs a real deploy.

**Not pinned.** `vercel build` downloads the `@vercel/rust` builder from npm when it runs; CLI 68.7.0 resolved 33.0.0, the current release. A new builder release could change the build. The output checks above catch a missing function, a changed route or a newer glibc requirement.

## Operator console shell

`scripts/build-vercel-prebuilt.sh` builds the operator console before `vercel build`: `node build.mjs` in `operator-app/` (plain Node, vendored integrity-checked React, no package manager). It stages only `index.html` and nine assets (scripts, the stylesheet and four Inter fonts) into `vercel-static/operator/`, under one content-addressed version directory, and appends each React license to its bundle.

`vercel.json` serves `GET`/`HEAD` on `/`, `/operator` and `/operator/` as that page (`no-store`) and the fingerprinted assets as immutable files. Every other path, including `/operator/api/*`, goes to `api/billing`. Of those it mounts only the session check `GET /operator/api/session` (zero sign in plus the operator grant, see [operator-identity.md](operator-identity.md)); the console client accepts only fixture sessions, so the shell stays locked in production. The local fixture server is never staged. `tests/operator_packaging.py --static .vercel/output/static` checks the packaged output; CI runs it in the `Check packaged operator shell` step of `.github/workflows/ci.yml`.

## GitHub Actions

**Release model (the owner's decision):** every commit that lands on `main` is deployed to Vercel production automatically, by GitHub Actions and not by Vercel's Git integration. Vercel's own Git deployments stay off, so each commit gets exactly one production deployment. This replaced the earlier manual-only release.

`.github/workflows/ci.yml` runs on pull requests into `main`, on pushes to `main`, and on a manual run (`workflow_dispatch`):

- **`ci` (Build and test):** runs `scripts/ci-check.sh build` and `scripts/ci-check.sh test`: `cargo build --workspace --all-targets --locked`, `cargo test --workspace --locked` (including `tests/vercel_config.rs`, below), the operator console build, node tests and `operator-app/check-coverage.py`, `cargo build --locked -p z-billing-vercel --bin billing` and `scripts/test-vercel-bridge.py` (the script installs PostgreSQL's server binaries when they are missing). The merge queue runs the same script (`.aura/merge-queue.toml`), so the two can't drift apart: add checks to the script, not to the workflow. It then builds the production output with `scripts/build-vercel-prebuilt.sh` and smoke-tests that executable. On runs for `main` it also uploads the output as a tarball and reports its SHA-256. It uses no secrets. PRs run under `pull_request` (not `pull_request_target`), so they get a read-only token and no environment secrets.
- **`postgres-tests` (PostgreSQL tests):** calls `.github/workflows/postgres-tests.yml`, which runs every ignored test that needs a disposable PostgreSQL server (`scripts/ci-check.sh postgres`, which the merge queue also runs, against a throwaway local cluster). It is part of the same run so a release can wait for it.
- **`release-gate`:** runs on `main` only, after both test jobs passed, with no secrets. It lets the run release only if its commit is still the tip of `main`. A push run whose commit has been overtaken is marked "not released" and stops there, green; the newer commit's run releases instead.
- **`deploy-production`:** runs only when the gate says so, in the GitHub environment `zpay-vercel-production-env`. It checks once more that `main` has not moved, checks that the secrets and variable below are set, downloads the output `ci` built, verifies its SHA-256 and deploys it with `vercel deploy --prebuilt --prod`. Then it confirms through the Vercel API that the new deployment is READY, was built from this commit and is the one the production host points at (`scripts/inspect-vercel-production.py --confirm-release`), and runs `scripts/check-vercel-health.sh` against the production URL. Pull requests skip it, so PR jobs never load the environment.

What this guarantees:

| Guarantee | How |
|---|---|
| A commit reaches production only if CI passed for that exact commit. | `deploy-production` needs `ci`, `postgres-tests` and `release-gate` from the same run, and deploys the very output `ci` built and smoke-tested, pinned by SHA-256. A red commit never gets there. |
| One production deployment per commit. | Only this job deploys. Vercel's Git deployments are off three ways (see [below](#vercel-git-deployments-are-disabled)). Re-running the job or releasing by hand creates another deployment of the same commit, on purpose. |
| Merges that land close together do not race. | One release runs at a time (`concurrency: vercel-production`, never cancelled midway). Only the tip of `main` may queue for it, and it checks the tip again once it holds the lock, so production ends on the newest commit and never goes back to an older one. |
| A failed deploy or health check is visible. | Either makes the run red. So does a deployment that did not take over the production host. |

The `ci.yml@main` and tip-of-`main` checks live in the workflow file. Someone who can push a branch could dispatch an edited copy of the workflow from that branch with the checks removed. Only the environment's branch policy stops that copy from reaching the secrets, which is why requirement 2 below matters.

Two consequences of "only the tip is released" are worth knowing:

- When several merges land within one CI run's duration, the earlier commits are not deployed one by one. Their runs end green with a "not released" note and the newest commit is deployed. Production skips intermediate commits; it does not lag behind.
- If the tip of `main` is red, nothing is released until a green commit lands on top of it, even if the commit before it was green and was skipped as overtaken. Fix forward or revert; the next green tip is released.

### What a release needs (standing requirements)

These must hold for every release, automatic or manual. The read-only inspection workflow below reports most of them.

1. **Environment secrets and variable.** In **GitHub → Settings → Environments → `zpay-vercel-production-env`**:

   | Kind | Name | Value |
   |---|---|---|
   | Secret | `VERCEL_TOKEN` | A Vercel access token that can read the project and create deployments in it. The token in place is restricted: the inspection found it reads the project but not its user or team. That is enough: the CLI's `deploy` command has a fallback for exactly that refusal (403 `team_unauthorized`), and the first automatic release was created with this token. |
   | Secret | `VERCEL_ORG_ID` | The team ID (`team_...`), from **Vercel → Team Settings → General**. |
   | Secret | `VERCEL_PROJECT_ID` | The project ID (`prj_...`), from **Project Settings → General**. |
   | Variable | `VERCEL_PRODUCTION_URL` | The production base URL the health check calls: `https://zpay.zero.tech`. HTTPS, no path. It must not sit behind Vercel Authentication. |

   Nothing else is read from GitHub. `GITHUB_TOKEN` is provided automatically with read-only access.
2. **The environment allows only `main`.** **Deployment branches and tags** is set to **Selected branches and tags** with only `main`. It has no required reviewers and no wait timer. Adding either would hold every automatic release: a required reviewer makes each merge wait for an approval in the run, and a wait timer delays each release by that long. Add them only if that is wanted.
3. **Vercel project settings.**

   | Setting | Value | Why |
   |---|---|---|
   | Root Directory | `./` (repository root) | Required, and in place. The CLI applies the project's Root Directory to `vercel deploy` ([Root Directory](https://vercel.com/docs/builds/configure-a-build#root-directory): "This setting also applies to Vercel CLI"), so with a subdirectory it would look for `.vercel/output` there and the deploy would fail. Vercel also reads `vercel.json` from the Root Directory. |
   | Framework Preset, build overrides, Node.js Version | Any | Not used by prebuilt deploys. The project's preset is `rust`; the build script sets none. |
   | Ignored Build Step | "Don't build anything" (`exit 0`), in place | Prebuilt deploys have no build step for it to cancel (see below). |
   | Git connection | Connected with automatic deployments off, in place | The workflow uploads files and needs no Git connection. |
   | Production domains | Assigned automatically | A new production deployment must take over `zpay.zero.tech`. Vercel turns this off after an Instant Rollback; see "Getting back to the last good deployment". |
   | Production environment variables | `DATABASE_URL` and the service settings in the README | Read by the function at runtime. The workflow never reads or sets them. A deployment gets the variables that exist when it is created, so a variable added later needs a new release. |
4. **Database migrations come first.** The function does not run migrations on startup. A change that needs a new migration in `crates/z-billing-store/migrations` is released the moment it merges, so apply the migration to the production database **before** merging the change. Today the files are versions 1-7, 9-12 and 14-18: sixteen files, the newest `0018_billing_catalog.sql` (there are no files 0008 and 0013). `0017` only creates the Stripe test-mode tables, which nothing reads until `STRIPE_TEST_API_KEY` is set (see [operator-stripe-modes.md](operator-stripe-modes.md)), so live billing does not depend on it; apply it before setting the test keys. `0018` only creates and seeds the billing catalog tables ([billing-catalog.md](billing-catalog.md)); only the `/v1/catalog` and `/operator/api/catalog` routes read them, and those answer 500 until it is applied. A read-only check: `SELECT version FROM _sqlx_migrations WHERE success ORDER BY version;` must list exactly those. The release job does not check this, because that would put the production database URL on the runner for every deploy. Migration state is checked outside this repository.

The first automatic release was commit `3922edc` on 2026-12-08 02:25Z ([run 47969940290](https://github.com/cypher-asi/zpay/actions/runs/47969940290)): deployed with the restricted token, promoted to `zpay.zero.tech`, `/health` 200. The function connects to PostgreSQL before it serves anything, so a 200 also means `DATABASE_URL` was present and the database accepted the connection.

Known gaps when automatic releases were switched on, recorded so nobody has to rediscover them:

- **Migration state is unknown.** `DATABASE_URL` is stored in Vercel as a Sensitive variable, which the API never returns. The coordinator decided the first automatic release should not wait for it: production was already answering HTTP 500 on every request, from a deployment made before the adapter existed and created without `DATABASE_URL` (the project's database variables were not among its variables). So no earlier deployment of this project ever connected to the database, let alone migrated it. `/health` touches no database, so a green health check says nothing about migrations. To settle it, run `sqlx migrate run --source crates/z-billing-store/migrations` with `DATABASE_URL` set to the production database: it applies whatever is missing and does nothing when all sixteen are there.
- **`ZPAY_API_KEY` is not set on the Vercel project.** (The deprecated name `SERVICE_API_KEY` is still read when `ZPAY_API_KEY` is unset or empty, so a project that sets only the old name is not affected.) The function starts and `/health` answers without it, but every call authenticated with `X-API-Key` is refused with 401: `POST /v1/usage`, `/v1/usage/batch`, `/v1/usage/quote`, `/v1/usage/check`, and `POST /v1/credits/signup-grant`, `/daily-grant` and `/referral-grant`. Set it under **Vercel → Project → Settings → Environment Variables** (Production) and release again.
- **Preview deployments would use the production database.** One `DATABASE_URL` variable targets both Production and Preview. Previews are switched off, so nothing uses it today. Give Preview its own database before previews are ever turned back on.

### Releasing by hand

The automatic release needs nothing from anyone. To release the tip of `main` again (after fixing a secret, a Vercel setting or an environment variable, or after a failed deploy):

1. Copy the full SHA of the tip of `main`.
2. Open **Actions → CI → Run workflow**, choose branch `main` and paste the SHA into `commit`. Or run `gh workflow run ci.yml --repo cypher-asi/zpay --ref main -f commit=<sha>`.
3. The run builds and tests that commit again, then deploys it. If `main` moved after you copied the SHA, the run fails; start it again with the new tip.

Starting or re-running a run needs the `actions: write` permission on the repository. The Aura agents' GitHub App token does not have it (both calls answer HTTP 403 "Resource not accessible by integration"), so an agent cannot release by hand: it lands a commit through the merge queue instead, and that commit is released like any other.

Only the tip can be released this way. Re-running the failed `deploy-production` job of the tip's own run does the same without rebuilding, for as long as its artifact is kept (7 days). To put an older commit back in production, use one of the two ways below.

### Getting back to the last good deployment

A failed health check fails the run, but by then the new deployment is already live. Two ways back:

- **Instant Rollback (fast, no rebuild).** In Vercel, open the project → **Deployments**, find the last good Production deployment → **⋮ → Instant Rollback** (or `vercel rollback`). The domain points at the old deployment within seconds. Be aware of the side effect: after a rollback Vercel stops assigning the production domain to new deployments, so later releases deploy but do not go live, and their runs fail at "Confirm the production domain serves this deployment" saying so. To resume, promote a deployment (**Deployments → ⋮ → Promote**, or the **Manage** button on the production tile); that switches automatic assignment back on. A rolled-back deployment keeps the environment variables it was created with.
- **Revert the commit (slower, keeps `main` and production the same).** Revert the bad commit through the merge queue. The revert is a new commit on `main`, so it is built, tested and released like any other.

After an Instant Rollback, `main` is ahead of production until a fixed commit is released and promoted. Prefer the revert unless production is down.

### Inspecting production (read-only)

`.github/workflows/vercel-inspect.yml` answers what nobody can otherwise see from the repository: what is deployed, and how the Vercel project is set up. It deploys nothing and changes nothing.

Run it from `main`, then read the run's summary:

```sh
gh workflow run vercel-inspect.yml --repo cypher-asi/zpay --ref main
gh run watch --repo cypher-asi/zpay "$(gh run list --repo cypher-asi/zpay --workflow vercel-inspect.yml --limit 1 --json databaseId --jq '.[0].databaseId')"
```

Or open **Actions → Vercel production inspection → Run workflow** and choose `main`. A run from any other branch skips the inspection, and the environment's branch policy would refuse it the secrets anyway.

The run has two jobs:

- **`self-test`** uses no secrets. It runs `scripts/test-inspect-vercel-production.py`, which points the inspection script at a stub of the Vercel API on `127.0.0.1`. It fails if the script sends anything but GET requests or if any secret-like value planted in the stub's responses shows up in the output. Pull requests that touch the workflow, the two scripts or the migrations run this job only.
- **`inspect`** runs after it, only for a manual run on `main`, with the secrets and the variable of `zpay-vercel-production-env` (`deployment: false`, so GitHub records no deployment). It runs `scripts/inspect-vercel-production.py` and writes the report to the log and the run summary.

What the report covers:

| Section | What it reads | What it tells you |
|---|---|---|
| Credentials | `GET /v2/user`, `/v2/teams/{id}`, `/v9/projects/{id}` | Which of `VERCEL_TOKEN`, `VERCEL_ORG_ID` and `VERCEL_PROJECT_ID` fails, with the HTTP status and Vercel's error code. A restricted token that reads the project but not its user or team is reported as working: the project's owner confirms the team ID. |
| Project settings | The project record | Root Directory, build overrides, Ignored Build Step, the Git connection, and whether the root `vercel.json` (and so `git.deploymentEnabled`) is the file Vercel reads. |
| Deployments | `GET /v7/deployments` (newest 100) | Target, state, source (`git` or `cli`), commit and time of each; whether a Production deployment in state READY exists; and recent `main` commits lined up with their deployments. |
| Production domain | Project domains, `GET /v4/aliases/{host}`, the serving deployment | Whether the host in `VERCEL_PRODUCTION_URL` is a domain of the project, which deployment serves it, its commit, and whether it was created with `DATABASE_URL`. |
| Health and runtime log | `GET /health` twice while following the deployment's runtime log | The status of `/health` and, when it fails, the cause it can recognise (no `DATABASE_URL`, database unreachable, missing glibc, panic, and so on) and how far startup got. |
| Environment variables | `GET /v10/projects/{id}/env` | For variables the code reads: name, type and targets. Whether Preview shares Production's `DATABASE_URL`. |

The run is green when every check passed. It is red when a credential fails or carries stray whitespace, the project's owner is not `VERCEL_ORG_ID`, no READY deployment serves the production host, `GET /health` does not answer 200 with status ok, a section cannot be read, Production has no `DATABASE_URL`, or the Root Directory is not the repository root. The summary's **Result** section says which. Findings that do not stop a release by themselves, such as a serving deployment taken from the project record because the host has no alias record, are listed there as "Worth a look".

What it never does or prints, and why:

- The repository is public, so run logs and summaries are public. The script echoes nothing from outside. A value from Vercel or the function's log reaches the report only as a word from a fixed list, a yes/no, a count, a time, a commit SHA or deployment ID checked for its form, or a name that also exists in the checkout; anything else shows as "other" or "not shown". Response bodies, commands, domain names and branch names are not printed (branches are grouped as `main`, `aura/...`, `codex/...` or "another branch").
- Deployment IDs are shortened and deployment URLs are left out, because an old deployment's URL would let anyone call old code.
- Runtime log lines are matched against known failure signatures and only the fixed label of a match is printed. Lines it does not recognise are counted, not shown.
- Environment variable values are never printed. A `DATABASE_URL` value the API returns is held in memory only, to compare Production's with Preview's, and removed from every output line together with its host, user, password and database name. The script never connects to a database.
- A variable stored in Vercel as Secret (formerly Sensitive) is write-only: the API does not return its value. If `DATABASE_URL` is stored that way the report says so, and Preview's value is not compared with it. Like every other value, it is never printed and is removed from every output line with its parts.

### Deploy drift check

`ci.yml` can leave production behind while every run stays green: a commit that passed but was overtaken by a commit that then failed is never released, and a skipped release job shows green too. `.github/workflows/deploy-drift.yml` catches that. Every 30 minutes, and by hand (`gh workflow run deploy-drift.yml --repo cypher-asi/zpay --ref main`, optional `-f grace_minutes=N`), it runs `scripts/check-deploy-drift.py`, which:

- finds the newest `main` commit whose `ci.yml` test jobs all passed (every job except `Release gate` and `Deploy to Vercel production`, so a commit whose tests passed but whose deploy failed still counts);
- reads the commit `https://zpay.zero.tech/health` reports (`commit`, see [Production build](#production-build-prebuilt));
- fails the run when production is behind that commit, on a commit off `main`, or does not report one, once the commit's CI run finished more than 20 minutes ago. While a run for a newer `main` commit is still going, it waits up to 90 minutes more, since that run may release. A normal release finishes inside its run (about 5 minutes).

A red run means production is behind: look at the newest `ci.yml` runs on `main`, then fix forward or release the tip by hand (see [Releasing by hand](#releasing-by-hand)). GitHub emails a failed scheduled run to whoever last changed its schedule; the run's summary names both commits. It is read-only: GET requests only, to the GitHub API with the run's read-only token (`contents: read`, `actions: read`) and to `/health` with no credentials; no secrets, no environment, no deploys. Pull requests that change it run `scripts/test-check-deploy-drift.py` against a loopback stub instead.

### Vercel Git deployments are disabled

The Vercel project is linked to `cypher-asi/zpay`. With the link alone, Vercel's Git integration would deploy every push to the production branch to production and every other branch to a preview, without waiting for CI and next to the deployment `deploy-production` makes. Production has no sandbox (live Neon database, `zpay-vercel-production-env`), so deploys go only through `deploy-production`, which runs after the tests and is visible in Actions. Until 2026-12-07 17:10Z the integration did deploy every merge and every pushed branch; those deployments are still listed in Vercel. Three guards keep it off now:

- **Dashboard (owner):** the Git option that creates deployments is disabled and Ignored Build Step is "Don't build anything" (both confirmed by the inspection). These cover every branch, whatever its files say.
- **Repository:** `vercel.json` sets `"git": { "deploymentEnabled": false }`. The project's Root Directory is the repository root, so this is the file Vercel reads. The boolean `false` turns off automatic deployments for all branches. The object form (`{ "branch": false }`) only covers listed branches and leaves the rest on, so it is not used. `tests/vercel_config.rs` (run by `cargo test --workspace` in `ci`) fails if the setting is removed or changed to the object form, if another Vercel config file (`vercel.ts`, `vercel.toml`, ...) appears beside `vercel.json`, or if the output directory or the route to `/api/billing` changes.
- **Workflow:** `deploy-production` deploys prebuilt output only, so its releases do not depend on Vercel building anything.

What Vercel's docs say, and what they leave open:

- [Git configuration](https://vercel.com/docs/project-configuration/git-configuration): `git.deploymentEnabled` "specify branches that should not trigger a deployment upon commits"; setting it to `false` turns off automatic deployments for all branches.
- [GitHub Actions with Vercel](https://vercel.com/kb/guide/how-can-i-use-github-actions-with-vercel) recommends this pairing: set `deploymentEnabled` to `false` to hand deployment to Actions, which deploy with the CLI. The setting only stops commit-triggered deploys, not CLI deploys. The guide notes that CLI deployments carry less Git metadata than Git-integration ones; the job adds `githubCommitSha` with `--meta`.
- [Ignored Build Step](https://vercel.com/docs/project-configuration/project-settings#ignored-build-step): the command runs "when your deployment enters the `BUILDING` state" and cancels the build if it exits 0; "Don't build anything" means "a new build will never be issued". The docs frame it around Git pushes but do not say whether it also cancels a source-upload CLI deploy (`vercel deploy` without `--prebuilt`). The workflow avoids the question: [`vercel deploy --prebuilt`](https://vercel.com/docs/cli/deploy#prebuilt) uploads the output of a local `vercel build`, which "allows a Vercel Deployment to be created without sharing the Vercel Project's source code with Vercel" ([`vercel build`](https://vercel.com/docs/cli/build)), so Vercel has no build step to run the command in. The docs do not state "prebuilt skips the Ignored Build Step" in those words; it follows from there being no build. A first release confirms it.
- The docs do not say in so many words that `git.deploymentEnabled` is read from the pushed commit's own `vercel.json`. They present it as file configuration, like the rest of `vercel.json`, which Vercel reads from the deployed source in the project's Root Directory; that reading was not verified against the hosted project. Two consequences follow. A commit that adds the setting is itself skipped; here it has been on `main` since `f393427`. A branch whose tree lacks it is not covered: the older `codex/*` branches on `origin` predate `vercel.json`, so a push to one of them would create a Git deployment if the dashboard guards were off. The dashboard guards cover them; deleting the stale branches would remove the gap from the repository side.

## Review and deployment scope

Pushing a review branch deploys nothing. Merging to `main` releases to production through `deploy-production` once CI passes. Keep Vercel Git deployment disabled and static output restricted.

Source uploads are restricted by the root `.vercelignore`, an allowlist: only `api/`, `crates/`, `.cargo/`, `Cargo.toml`, `Cargo.lock`, `vercel.json` and `vercel-static/` are sent, and `target`, `.secrets` and `.env*` are excluded at any depth. Add a path there before the Rust build depends on it. `deploy-production` makes no source upload: `--prebuilt` sends only `.vercel/output`. `zpay.zero.tech` is a verified domain of the Vercel project (confirmed by the inspection).
