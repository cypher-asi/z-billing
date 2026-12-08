# Vercel Rust preview

The repository-root billing adapter exists and has been exercised locally. It is not approved for cloud use. No deployment, push or cloud change was made, and no services were left running.

## Connection status

Vercel CLI 63.1.2 was present, but `vercel whoami` failed locally with error 13. This did not establish whether the operator was signed in. The checkout has no local Vercel project or repository-link metadata. Remote project and Git connection status remain unknown: missing local metadata does not rule out an existing remote connection.

## Operator verification

When network access is authorized, run these read-only checks outside the checkout. There is no need to link the directory or deploy.

1. Run `vercel whoami` and confirm the expected account. If the local error persists, stop and record it rather than treating it as a sign-in failure. If the CLI explicitly requires sign-in, the operator can run `vercel login`, complete the official browser prompt, then retry `vercel whoami`. Login changes the local authentication state; it is not a read-only check. Do not share credentials or tokens.
2. Run `vercel teams ls` and identify the expected team slug. Run `vercel project ls --scope <team-slug>` (substitute the actual slug) and confirm the expected project is listed under that team.
3. In the Vercel dashboard, open that team's project and view **Settings → Git**. Compare the connected repository owner and name with the expected repository. A project listing alone does not verify a Git connection. If access is missing, report the connection as unverified; do not create a project, connect a repository, or change settings to complete the check.

## Runtime fit

The [official Vercel Rust runtime guide](https://vercel.com/docs/functions/runtimes/rust) describes a beta function bridge: a Cargo binary under `api/` hands requests to a handler through `vercel_runtime` v2. The root workspace now includes the `billing` function (`api/billing.rs`, package `z-billing-vercel`). It passes requests from the runtime to the billing Axum router. Its default member, `z-billing-service`, runs a long-lived Axum server that binds `LISTEN_ADDR` (default `0.0.0.0:8080`). A function invocation does not guarantee that the same process will serve the next request or continue background work after responding.

The default service uses PostgreSQL. Although `z-billing-store` enables RocksDB by default when built on its own, the service disables the store's default features. PostgreSQL keeps billing state outside the process and does not require persistent local disk on the service host. The optional `rocksdb-backend` feature requires libclang to build; using RocksDB for billing state would require durable local disk, not temporary function storage. The README requires `DATABASE_URL` and `SERVICE_API_KEY` for the service and lists additional auth and provider settings. None are needed by the probe.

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

**Avoid bare `cargo run`.** A separate, incidental run unexpectedly reached an existing local database and reported a migration mismatch. That run was not the isolated fixture test; the error does not establish that the existing database was untouched. Broader `cargo test` coverage is blocked by tests referencing the feature-gated `RocksStore`; broader Clippy checks hit existing lints.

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

**glibc.** For local (prebuilt) builds `@vercel/rust` cross-compiles with `cargo zigbuild`, linking against zig's glibc stubs instead of the build host's glibc. Vercel builds Rust functions natively on Amazon Linux 2023 (glibc 2.34, per [the build image docs](https://vercel.com/docs/builds/build-image)), so its runtime runs binaries that need glibc 2.34; that is the limit the build script enforces. Recorded on an Ubuntu 24.04 host (glibc 2.39):

| Binary | Newest glibc symbol | In `amazonlinux:2023` (glibc 2.34) |
|---|---|---|
| `target/debug/billing` (host `cargo build`) | `GLIBC_2.39` | Fails to load: ``version `GLIBC_2.39' not found`` |
| Prebuilt `executable` (cargo-zigbuild) | `GLIBC_2.30` | Loads, then stops with `billing function requires DATABASE_URL` (expected without settings) |

The prebuilt executable also passed `scripts/test-vercel-bridge.py`. Not verified: the hosted runtime itself, which needs a real deploy.

**Not pinned.** `vercel build` downloads the `@vercel/rust` builder from npm when it runs; CLI 68.7.0 resolved 33.0.0, the current release. A new builder release could change the build. The output checks above catch a missing function, a changed route or a newer glibc requirement.

## GitHub Actions

`.github/workflows/ci.yml` runs on pull requests into `main`, on pushes to `main`, and on a manual run (`workflow_dispatch`) for production releases:

- **`ci` (Build and test):** installs clang, libclang and a C++ toolchain (for `librocksdb-sys`) plus PostgreSQL and `iproute2`, then runs `cargo build --workspace --all-targets --locked`, `cargo test --workspace --locked` (including `tests/vercel_config.rs`, below), `cargo build --locked -p z-billing-vercel --bin billing` and `scripts/test-vercel-bridge.py`. It then builds the production output with `scripts/build-vercel-prebuilt.sh` and smoke-tests that executable. On a release run it also uploads the output as a tarball and reports its SHA-256. It uses no secrets. PRs run under `pull_request` (not `pull_request_target`), so they get a read-only token and no environment secrets.
- **`deploy-production` (manual release):** runs only when an operator starts the workflow by hand (`workflow_dispatch`) on `main`, after `ci` passed in the same run, in the GitHub environment `zpay-vercel-production-env`. It refuses unless the run is on `main`, the workflow file is `ci.yml` from `main`, the typed SHA is the commit the run tested and that commit is still the tip of `main`. It checks that the secrets and variable below are set, downloads the output `ci` built, verifies its SHA-256, deploys it with `vercel deploy --prebuilt --prod`, then runs `scripts/check-vercel-health.sh` against the production URL. Pull requests and pushes skip it, so merging to `main` never deploys and PR jobs never load the environment.

The `ci.yml@main` and tip-of-`main` checks live in the workflow file. Someone who can push a branch could dispatch an edited copy of the workflow from that branch with the checks removed. Only the environment's branch policy stops that copy from reaching the secrets, which is why step 2 below is required.

### Before the first release (owner)

1. **Environment secrets and variable.** In **GitHub → Settings → Environments → `zpay-vercel-production-env`**, set:

   | Kind | Name | Value |
   |---|---|---|
   | Secret | `VERCEL_TOKEN` | A Vercel access token scoped to the team that owns the project. |
   | Secret | `VERCEL_ORG_ID` | The team ID (`team_...`), from **Vercel → Team Settings → General**. |
   | Secret | `VERCEL_PROJECT_ID` | The project ID (`prj_...`), from **Project Settings → General**. |
   | Variable | `VERCEL_PRODUCTION_URL` | The production base URL the health check calls, such as `https://zpay.zero.tech` or the project's production `*.vercel.app` domain. HTTPS, no path. It must not sit behind Vercel Authentication. |

   Nothing else is read from GitHub. `GITHUB_TOKEN` is provided automatically with read-only access.
2. **Restrict the environment to `main`.** On the same page, set **Deployment branches and tags** to **Selected branches and tags** and add only `main`. Optionally add **Required reviewers**, so each release waits for a second person. The environment has no protection rules today.
3. **Vercel project settings.** These are what the workflow needs:

   | Setting | Value | Why |
   |---|---|---|
   | Root Directory | `./` (repository root) | Required. The CLI applies the project's Root Directory to `vercel build` and `vercel deploy` ([Root Directory](https://vercel.com/docs/builds/configure-a-build#root-directory): "This setting also applies to Vercel CLI"), so with a subdirectory it would look for `.vercel/output` there and the deploy would fail. Vercel also reads `vercel.json` from the Root Directory, so with `crates/z-billing-service` the root `vercel.json`, its route and `git.deploymentEnabled` were all ignored. |
   | Include files outside the root directory | Any | Not used at the repository root. |
   | Framework Preset | Other | Not used by prebuilt deploys; the build script sets no framework. |
   | Build, Output, Install command overrides | Off | Not used by prebuilt deploys; `vercel.json` sets the output directory. |
   | Node.js Version | Any | The function is a Rust executable; prebuilt deploys run no Node build. |
   | Ignored Build Step | "Don't build anything" is fine | Prebuilt deploys have no build step for it to cancel (see below). |
   | Git connection | Disconnected, or connected with automatic deployments off | Either is fine: the workflow uploads files and needs no Git connection. Disconnecting is the strongest off switch. |
   | Production environment variables | `DATABASE_URL` and the service settings in the README | Read by the function at runtime. The workflow never reads or sets them. |
4. **Database migrations.** The function does not run migrations on startup, so the production database must already have every migration in `crates/z-billing-store/migrations`, through `0016_wilder_wild_spent.sql`, before the first deploy. Apply them through the team's usual migration path; the workflow never touches the database. A read-only check: `SELECT version FROM _sqlx_migrations WHERE success ORDER BY version;` must list 1-7, 9-12 and 14-16 (there are no files 0008 and 0013). The inspection workflow below runs that check against production and reports the result.

### Releasing to production

A production release is an explicit, manual trigger of a reviewed, CI-passed `main` commit. Automatic deploys on merge were rejected because the owner requires that merging to `main` must not deploy. A permanent off switch was also rejected, because releases still need a path.

1. Confirm the four steps above. In particular, the production database has migrations through 0016.
2. Pick the reviewed commit at the tip of `main` and copy its full SHA.
3. Open **Actions → CI → Run workflow**, choose branch `main` and paste the SHA into `commit`. Or run `gh workflow run ci.yml --repo cypher-asi/zpay --ref main -f commit=<sha>`.
4. The run builds and tests that commit and its prebuilt output (`ci`). `deploy-production` starts only after `ci` passes, and waits for approval if the environment requires reviewers. If `main` moved after you copied the SHA, the release stops; start it again with the new tip.
5. The run summary shows the deployment URL and the health check result. A failed health check fails the run, but the deployment is already live: roll back in Vercel (**Deployments → Instant Rollback**) if needed.

### Inspecting production (read-only)

`.github/workflows/vercel-inspect.yml` answers what nobody can otherwise see from the repository: what is deployed, how the Vercel project is set up, and which migrations the production database has. It deploys nothing and changes nothing.

Run it from `main`, then read the run's summary:

```sh
gh workflow run vercel-inspect.yml --repo cypher-asi/zpay --ref main
gh run watch --repo cypher-asi/zpay "$(gh run list --repo cypher-asi/zpay --workflow vercel-inspect.yml --limit 1 --json databaseId --jq '.[0].databaseId')"
```

Or open **Actions → Vercel production inspection → Run workflow** and choose `main`. A run from any other branch skips the inspection, and the environment's branch policy would refuse it the secrets anyway.

The run has two jobs:

- **`self-test`** uses no secrets. It runs `scripts/test-inspect-vercel-production.py`, which points the inspection script at a stub of the Vercel API on `127.0.0.1` and a throwaway PostgreSQL cluster. It fails if the script sends anything but GET requests or if any secret-like value planted in the stub's responses shows up in the output. Pull requests that touch the workflow, the two scripts or the migrations run this job only.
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
| Database migrations | The decrypted Production `DATABASE_URL`, then `psql` | Applied, failed, changed and missing versions against `crates/z-billing-store/migrations`, and whether the tables and columns the files create exist. |

The run is green only when every section could be read and all expected migrations are applied. It is red when a credential fails or carries stray whitespace, a section cannot be read, the Root Directory is not the repository root, a migration is missing or failed, or a table or column a recorded migration creates is absent. The summary's **Result** section says which. Findings that do not stop a release by themselves, such as a migration applied from a file that has since changed, are listed there as "Worth a look".

What it never does or prints, and why:

- The repository is public, so run logs and summaries are public. The script echoes nothing from outside. A value from Vercel, the function's log or the database reaches the report only as a word from a fixed list, a yes/no, a count, a time, a commit SHA or deployment ID checked for its form, or a name that also exists in the checkout; anything else shows as "other" or "not shown". Response bodies, commands, domain names and branch names are not printed (branches are grouped as `main`, `aura/...`, `codex/...` or "another branch").
- Deployment IDs are shortened and deployment URLs are left out, because an old deployment's URL would let anyone call old code.
- Runtime log lines are matched against known failure signatures and only the fixed label of a match is printed. Lines it does not recognise are counted, not shown.
- Environment variable values are never printed. The database URL is held in memory, passed to `psql` through its environment (not its arguments), and removed from every output line together with its host, user, password and database name. `psql`'s own messages are never printed; a failed connection is reported as a class (authentication, DNS, timeout, TLS).
- The database is read in one transaction opened with `BEGIN TRANSACTION READ ONLY`, with a 15 second statement timeout, and rolled back.
- A variable stored in Vercel as Secret (formerly Sensitive) is write-only: the API does not return its value. If `DATABASE_URL` is stored that way the report says so and the migrations section is not read. There is no other route to the database from GitHub, by design.

### Vercel Git deployments are disabled

The Vercel project is linked to `cypher-asi/zpay`. With the link alone, Vercel's Git integration would deploy every push to the production branch to production and every other branch to a preview. Production has no sandbox (live Neon database, `zpay-vercel-production-env`), so deploys must go only through `deploy-production`, which is started by hand and visible in Actions. Three guards turn the Git integration's deploys off:

- **Dashboard (owner):** Ignored Build Step is "Don't build anything", and the Git connection can be removed entirely. These cover every branch, whatever its files say.
- **Repository:** `vercel.json` sets `"git": { "deploymentEnabled": false }`. The boolean `false` turns off automatic deployments for all branches. The object form (`{ "branch": false }`) only covers listed branches and leaves the rest on, so it is not used. `tests/vercel_config.rs` (run by `cargo test --workspace` in `ci`) fails if the setting is removed or changed to the object form, if another Vercel config file (`vercel.ts`, `vercel.toml`, ...) appears beside `vercel.json`, or if the output directory or the route to `/api/billing` changes.
- **Workflow:** `deploy-production` deploys prebuilt output only, so its releases do not depend on Vercel building anything.

What Vercel's docs say, and what they leave open:

- [Git configuration](https://vercel.com/docs/project-configuration/git-configuration): `git.deploymentEnabled` "specify branches that should not trigger a deployment upon commits"; setting it to `false` turns off automatic deployments for all branches.
- [GitHub Actions with Vercel](https://vercel.com/kb/guide/how-can-i-use-github-actions-with-vercel) recommends this pairing: set `deploymentEnabled` to `false` to hand deployment to Actions, which deploy with the CLI. The setting only stops commit-triggered deploys, not CLI deploys. The guide notes that CLI deployments carry less Git metadata than Git-integration ones; the job adds `githubCommitSha` with `--meta`.
- [Ignored Build Step](https://vercel.com/docs/project-configuration/project-settings#ignored-build-step): the command runs "when your deployment enters the `BUILDING` state" and cancels the build if it exits 0; "Don't build anything" means "a new build will never be issued". The docs frame it around Git pushes but do not say whether it also cancels a source-upload CLI deploy (`vercel deploy` without `--prebuilt`). The workflow avoids the question: [`vercel deploy --prebuilt`](https://vercel.com/docs/cli/deploy#prebuilt) uploads the output of a local `vercel build`, which "allows a Vercel Deployment to be created without sharing the Vercel Project's source code with Vercel" ([`vercel build`](https://vercel.com/docs/cli/build)), so Vercel has no build step to run the command in. The docs do not state "prebuilt skips the Ignored Build Step" in those words; it follows from there being no build. A first release confirms it.
- The docs do not say in so many words that `git.deploymentEnabled` is read from the pushed commit's own `vercel.json`. They present it as file configuration, like the rest of `vercel.json`, which Vercel reads from the deployed source in the project's Root Directory; that reading was not verified against the hosted project. Two consequences follow. A commit that adds the setting is itself skipped; here it has been on `main` since `f393427`. A branch whose tree lacks it is not covered: the older `codex/*` branches on `origin` predate `vercel.json`, so a push to one of them would create a Git deployment if the dashboard guards were off. The dashboard guards cover them; deleting the stale branches would remove the gap from the repository side.

## Review and deployment scope

The owner confirmed that review-branch pushes and merges for `cypher-asi/zpay` cannot trigger deployments. This permits normal code review and merge, not deployment or cloud configuration changes. Keep Vercel Git deployment disabled and static output restricted.

Source uploads are restricted by the root `.vercelignore`, an allowlist: only `api/`, `crates/`, `.cargo/`, `Cargo.toml`, `Cargo.lock`, `vercel.json` and `vercel-static/` are sent, and `target`, `.secrets` and `.env*` are excluded at any depth. Add a path there before the Rust build depends on it. `deploy-production` makes no source upload: `--prebuilt` sends only `.vercel/output`. `zpay.zero.tech` is the intended domain only; these checks do not verify a domain binding or hosted ingress.
