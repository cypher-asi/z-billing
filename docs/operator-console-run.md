# Running and reviewing the operator console

## In production

`/`, `/operator` and `/operator/` serve the React shell. The billing service
answers the console's API: `/operator/api/session` (the operator check, plus a
bearer-token-to-cookie sign-in and sign-out), `/operator/api/workflows` (the
live catalog) and `/operator/api/actions/:id` (live readbacks and live Stripe
Checkout and Portal for the operator's own account). Every route requires a
zero sign in session whose identity is in `OPERATOR_IDENTITY_IDS`. The console
shows **Mode: LIVE** in production and **Mode: FIXTURE** against the local
fixture server. See [operator-console-live.md](operator-console-live.md) for
the API, sign-in and settings, and [operator-identity.md](operator-identity.md)
for the operator check. Until zero sign in and the operator list are
configured in production, the console stays on the **zero sign in** screen ([operator-sign-in.md](operator-sign-in.md)).

The staging billing check (`/operator/billing-check`, see
[operator-billing-check.md](operator-billing-check.md)) is a separate,
disabled-by-default Stripe test-mode page. It does not unlock the console.

## Local review (fixtures only)

```sh
cd operator-app
node build.mjs
node fixture-server.mjs --fixture-operator --port 4173
```

Open the printed `http://127.0.0.1:4173/operator` URL. Without
`--fixture-operator` the console stays locked. The server binds `127.0.0.1`,
keeps everything in memory, accepts no credentials and contacts nothing. Each
runnable workflow in `operator-app/workflows.json` is a disposable simulation;
results are labelled `Simulation:` and prove nothing about providers or
production access.

## Checks

```sh
node operator-app/build.mjs
node --test operator-app/test.mjs operator-app/fixture-access.mjs \
  operator-app/billing-scenarios.test.mjs operator-app/operations-scenarios.test.mjs \
  operator-app/fixture-server.mjs
python3 operator-app/check-coverage.py
cargo test --offline --locked -p z-billing-service --features test-auth --test console_workflows
cargo test --offline --locked -p z-billing-service \
  --test operator_check --test operator_console --test operator_session --test stripe_test_mode
cargo test --offline --locked -p z-billing-vercel --test vercel_config
python3 tests/operator_packaging.py
timeout -k 5s 180s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_browser.py
timeout -k 5s 330s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_sandbox_browser.py
```

The browser suites use the installed Python Playwright and a local Chromium
(`CHROME_BIN`); CI does not run them. CI (`.github/workflows/ci.yml`) runs the
offline build, the Node fixture suites, the route-coverage check and
`tests/operator_packaging.py --static` on the packaged output. Route coverage is explained in
[operator-console-coverage.md](operator-console-coverage.md), and what each test
establishes in [operator-evidence.md](operator-evidence.md).
