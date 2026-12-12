# Operator console route coverage

`python3 operator-app/check-coverage.py` checks that the console catalog
(`operator-app/workflows.json`) accounts for every HTTP route the billing
service mounts. It uses only the Python standard library and reads source; it
starts nothing and calls nothing.

## Method

The script walks the router built by `create_router` in
`crates/z-billing-service/src/routes.rs`. It follows `.route(...)` method
chains such as `get(a).post(b)`, `.nest(prefix, ...)`, `.merge(...)`, `let`
bindings and router-returning functions in `compat/*` and
`handlers/operator.rs`. It then checks that:

- every declared `METHOD /path` appears in some workflow's `routes`;
- no cataloged route is stale (declared nowhere);
- every non-test `.route(` call site in the scanned files was reached from
  `create_router`, so a parser gap cannot hide a route.

It prints `<workflows> workflows; <declared> declared ingress method+paths;
<cataloged> cataloged` and exits nonzero on any mismatch. At this revision:
30 workflows and 78 declared method+paths, all cataloged.

## Scope and exclusions

- **Conditionally mounted routes count.** The sandbox billing check
  (`/operator/billing-check*`) is mounted only when its gate is configured; it
  is ingress whenever that is true. The Stripe test-mode webhook (`POST /webhooks/stripe/test`,
  `handlers/stripe_test.rs`) likewise counts; it is mounted only when
  `STRIPE_TEST_API_KEY` and `STRIPE_TEST_WEBHOOK_SECRET` are set.
- **The live console API counts.** `GET /operator/api/workflows` and
  `POST /operator/api/actions/:id` (`handlers/operator_console.rs`) are always
  mounted; the fixture catalog lists them as the `live-console-api` protocol
  entry, because the live catalog itself is served by the billing service
  ([operator-console-live.md](operator-console-live.md)).
- **The billing catalog counts.** `GET /v1/catalog/*` (public reads) and
  `/operator/api/catalog/*` (operator-only writes, `handlers/catalog.rs`) are
  always mounted; the fixture catalog lists them as the `billing-catalog-read`
  and `billing-catalog-admin` protocol entries
  ([billing-catalog.md](billing-catalog.md)).
- **Test-only routes do not count.** Routers built only in `#[cfg(test)]`
  modules are never mounted.
- **Outbound calls are not routes.** The zOS entitlement callback and other
  outbound requests appear in the catalog as protocol entries for reference,
  not as ingress.

Coverage means each route is described and classified. It says nothing about
runtime behavior, authorization or deployment; see
[operator-evidence.md](operator-evidence.md) for what the tests establish.
