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

| `vercel build` context (CLI 63.1.2) | Recorded result |
|---|---|
| Unlinked checkout, no project settings | Stopped with `BUILD_PROJECT_SETTINGS_REQUIRED`. |
| Ordinary synthetic project settings, offline | Could not build: `cargo-zigbuild` was missing. |
| Clean temporary build with isolated synthetic project settings and `VERCEL_BUILD_IMAGE=offline-native` | Passed using the cached native x86 Cargo toolchain. |

The native build output contained the catch-all route (`/.*` to `/api/billing`) and the ELF executable referenced by the function configuration. The static output contained only `.gitkeep`. This verifies local packaging, not hosted ingress: whether the hosted rewrite delivers the original request URI to the billing router remains unverified.

## GitHub Actions

`.github/workflows/ci.yml` runs on pull requests into `main`, on pushes to `main`, and on a manual run (`workflow_dispatch`) for production releases:

- **`ci` (Build and test):** installs clang, libclang and a C++ toolchain (for `librocksdb-sys`) plus PostgreSQL and `iproute2`, then runs `cargo build --workspace --all-targets --locked`, `cargo test --workspace --locked`, `cargo build --locked -p z-billing-vercel --bin billing` and `scripts/test-vercel-bridge.py`. It uses no secrets. PRs run under `pull_request` (not `pull_request_target`), so they get a read-only token and no environment secrets.
- **`deploy-production` (manual release):** deploys to Vercel production with `vercel deploy --prod`, using `VERCEL_TOKEN`, `VERCEL_ORG_ID` and `VERCEL_PROJECT_ID` from the GitHub environment `zpay-vercel-production-env`. It runs only when an operator starts the workflow by hand (`workflow_dispatch`) on `main`. Pull requests and pushes skip it, so merging to `main` never deploys and PR jobs never load the environment.

### Releasing to production

A production release is an explicit, manual trigger of a reviewed, CI-passed `main` commit. Automatic deploys on merge were rejected because the owner requires that merging to `main` must not deploy. A permanent off switch was also rejected, because releases still need a path.

1. Pick the reviewed commit at the tip of `main` and copy its full SHA.
2. Open **Actions → CI → Run workflow**, choose branch `main` and paste the SHA into `commit`. Or run `gh workflow run ci.yml --repo cypher-asi/zpay --ref main -f commit=<sha>`.
3. The run builds and tests that commit (`ci`). `deploy-production` starts only after `ci` passes. It refuses to deploy unless the run is on `main` and the typed SHA equals the commit the run tested. If `main` moved after you copied the SHA, the release stops; start it again with the new tip.

Recommended hardening (repository settings, owner only): in **Settings → Environments → zpay-vercel-production-env**, add a deployment branch policy that allows only `main`, and optionally required reviewers. The environment has no protection rules today. The job's own `main` check lives in the workflow file, so without a branch policy someone could dispatch an edited workflow from another same-repository branch and reach the secrets.

## Review and deployment scope

The owner confirmed that review-branch pushes and merges for `cypher-asi/zpay` cannot trigger deployments. This permits normal code review and merge, not deployment or cloud configuration changes. Keep Vercel Git deployment disabled and static output restricted.

Source uploads are restricted by the root `.vercelignore`, an allowlist: only `api/`, `crates/`, `.cargo/`, `Cargo.toml`, `Cargo.lock`, `vercel.json` and `vercel-static/` are sent, and `target`, `.secrets` and `.env*` are excluded at any depth. Add a path there before the Rust build depends on it. `zpay.zero.tech` is the intended domain only; these checks do not verify a domain binding or hosted ingress.
