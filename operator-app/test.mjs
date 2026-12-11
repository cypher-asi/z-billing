// Offline tests for the operator console client: node --test test.mjs
//
// api.js runs against a scripted fake fetch that records every request, so
// each test can assert exactly what was (and was not) sent. app.js is
// imported without a DOM for its pure state helpers; build.mjs exports its
// integrity checks so tampering can be shown to stop the build.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import {
  ACTIONS_PATH,
  ForbiddenError,
  InvalidCatalogError,
  RejectedError,
  RequestRefusedError,
  SESSION_PATH,
  SessionRejectedError,
  UnauthorizedError,
  UncertainResultError,
  WORKFLOWS_PATH,
  createOperatorApi,
  locksConsole,
  validateCatalog,
  verifiedStripeUrl,
} from './src/assets/api.js';
import {
  KIND_LABELS,
  LIVE_KIND_LABELS,
  LIVE_MESSAGES,
  MESSAGES,
  SIGN_IN_MESSAGES,
  confirmLabel,
  labelsFor,
  messagesFor,
  signInFailureText,
  stripeLink,
  actionsReducer,
  countText,
  describeFailure,
  filterWorkflows,
  getCard,
  initialActions,
} from './src/assets/app.js';
import {
  BuildError,
  INTER_FONTS,
  ROOT,
  checkDependencyPins,
  checkIndexHtml,
  checkModules,
  checkStyles,
  verifyVendor,
} from './build.mjs';

const OK_SESSION = { mode: 'fixture', identityVerified: true, operatorAuthorized: true };

const CATALOG = [
  {
    id: 'balance',
    title: 'Read credit balance',
    category: 'Credits',
    kind: 'read',
    description: 'Reads the fixture balance.',
    evidence: 'routes.rs: /credits/balance',
    routes: ['GET /v1/credits/balance'],
  },
  {
    id: 'grant-credits',
    title: 'Grant credits',
    category: 'Credits',
    kind: 'write',
    description: 'Simulates a credit grant on the fixture ledger.',
    evidence: 'routes.rs: /credits/grant',
    routes: ['POST /v1/credits/grant'],
  },
  {
    id: 'stripe-webhook',
    title: 'Stripe webhook protocol',
    category: 'Payments',
    kind: 'protocol',
    description: 'How webhooks are verified.',
    evidence: 'webhooks.rs',
    routes: [],
  },
  {
    id: 'live-refund',
    title: 'Live refund',
    category: 'Payments',
    kind: 'blocked',
    description: 'Not available from the console.',
    evidence: 'No route.',
    routes: ['POST /v1/refunds'],
  },
];

const byId = (id) => CATALOG.find((workflow) => workflow.id === id);

function json(status, body) {
  return new Response(typeof body === 'string' ? body : JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

/**
 * A fake fetch that answers from a script of handlers, in order. Each handler
 * gets (path, init) and returns a Response or throws. Running past the end of
 * the script fails the test, so an unexpected retry cannot go unnoticed.
 */
function fakeFetch(...script) {
  const calls = [];
  const fetch = async (path, init) => {
    calls.push({ path, init, body: init?.body === undefined ? undefined : JSON.parse(init.body) });
    const next = script[calls.length - 1];
    if (!next) throw new Error(`unexpected request #${calls.length}: ${init?.method} ${path}`);
    return next(path, init);
  };
  return { fetch, calls, api: createOperatorApi(fetch) };
}

const reply = (status, body) => () => json(status, body);
const networkFailure = () => () => {
  throw new TypeError('fetch failed');
};

const posts = (calls) => calls.filter((call) => call.init.method === 'POST');

// --- import ---------------------------------------------------------------

test('api.js and app.js import in Node without a DOM', () => {
  assert.equal(typeof globalThis.document, 'undefined');
  assert.equal(typeof globalThis.window, 'undefined');
  assert.equal(typeof createOperatorApi, 'function');
  assert.throws(() => createOperatorApi(undefined), TypeError);
});

// --- session gate ---------------------------------------------------------

test('session gate: only an exact live-or-fixture/verified/authorized 200 passes', async (t) => {
  const failures = [
    ['HTTP 500', reply(500, OK_SESSION), SessionRejectedError],
    ['HTTP 201', reply(201, OK_SESSION), SessionRejectedError],
    ['HTTP 204', () => new Response(null, { status: 204 }), SessionRejectedError],
    ['HTTP 403', reply(403, OK_SESSION), SessionRejectedError],
    ['HTTP 401', reply(401, OK_SESSION), UnauthorizedError],
    ['missing identityVerified', reply(200, { mode: 'fixture', operatorAuthorized: true }), SessionRejectedError],
    ['missing operatorAuthorized', reply(200, { mode: 'fixture', identityVerified: true }), SessionRejectedError],
    ['identityVerified false', reply(200, { ...OK_SESSION, identityVerified: false }), SessionRejectedError],
    ['operatorAuthorized false', reply(200, { ...OK_SESSION, operatorAuthorized: false }), SessionRejectedError],
    ['identityVerified "true"', reply(200, { ...OK_SESSION, identityVerified: 'true' }), SessionRejectedError],
    ['operatorAuthorized "true"', reply(200, { ...OK_SESSION, operatorAuthorized: 'true' }), SessionRejectedError],
    ['operatorAuthorized 1', reply(200, { ...OK_SESSION, operatorAuthorized: 1 }), SessionRejectedError],
    ['mode "LIVE"', reply(200, { ...OK_SESSION, mode: 'LIVE' }), SessionRejectedError],
    ['mode "sandbox"', reply(200, { ...OK_SESSION, mode: 'sandbox' }), SessionRejectedError],
    ['mode missing', reply(200, { identityVerified: true, operatorAuthorized: true }), SessionRejectedError],
    ['mode "Fixture"', reply(200, { ...OK_SESSION, mode: 'Fixture' }), SessionRejectedError],
    ['array body', reply(200, [OK_SESSION]), SessionRejectedError],
    ['null body', reply(200, 'null'), SessionRejectedError],
    ['not JSON', reply(200, '<html>sign in</html>'), SessionRejectedError],
    ['network failure', networkFailure(), SessionRejectedError],
    ['redirected', () => Object.assign(json(200, OK_SESSION), { redirected: true }), SessionRejectedError],
  ];
  for (const [name, handler, ErrorType] of failures) {
    await t.test(name, async () => {
      const { api, calls } = fakeFetch(handler);
      const error = await api.openConsole().then(
        () => assert.fail('openConsole resolved'),
        (caught) => caught,
      );
      assert.ok(error instanceof ErrorType, `${name}: got ${error?.name}`);
      assert.equal(locksConsole(error), true);
      assert.deepEqual(
        calls.map((call) => call.path),
        [SESSION_PATH],
        'the catalog is never requested and the session is not retried',
      );
    });
  }
});

test('session gate: 401 and gate rejection are distinct errors', async () => {
  const unauthorized = await createOperatorApi(reply(401, {})).checkSession().catch((e) => e);
  const rejected = await createOperatorApi(reply(200, { ...OK_SESSION, mode: 'test' })).checkSession().catch((e) => e);
  assert.ok(unauthorized instanceof UnauthorizedError);
  assert.equal(unauthorized.status, 401);
  assert.ok(rejected instanceof SessionRejectedError);
  assert.ok(!(rejected instanceof UnauthorizedError));
});

test('catalog is fetched only after the session passes, with safe request options', async () => {
  const { api, calls } = fakeFetch(reply(200, OK_SESSION), reply(200, CATALOG));
  const { session, workflows } = await api.openConsole();
  assert.deepEqual({ ...session }, OK_SESSION);
  assert.deepEqual(workflows.map((w) => w.id), CATALOG.map((w) => w.id));
  assert.deepEqual(calls.map((call) => [call.init.method, call.path]), [
    ['GET', SESSION_PATH],
    ['GET', WORKFLOWS_PATH],
  ]);
  for (const { init } of calls) {
    assert.equal(init.redirect, 'error');
    assert.equal(init.credentials, 'same-origin');
    const headers = Object.keys(init.headers ?? {}).map((name) => name.toLowerCase());
    assert.ok(!headers.includes('authorization'), 'no tokens are sent');
    assert.ok(!headers.includes('cookie'));
  }
});

test('catalog 401 locks; catalog failures are never retried', async () => {
  const unauthorized = fakeFetch(reply(200, OK_SESSION), reply(401, {}));
  assert.ok((await unauthorized.api.openConsole().catch((e) => e)) instanceof UnauthorizedError);
  assert.equal(unauthorized.calls.length, 2);

  for (const handler of [reply(500, {}), networkFailure()]) {
    const { api, calls } = fakeFetch(reply(200, OK_SESSION), handler);
    const error = await api.openConsole().catch((e) => e);
    assert.ok(error instanceof UncertainResultError);
    assert.equal(locksConsole(error), false);
    assert.equal(calls.length, 2);
  }
});

// --- catalog validation ---------------------------------------------------

test('invalid catalogs and unsafe ids are rejected', async (t) => {
  const entry = CATALOG[0];
  const invalid = {
    'not an array': { workflows: CATALOG },
    'null': null,
    'entry not an object': ['balance'],
    'unknown kind': [{ ...entry, kind: 'admin' }],
    'missing title': [{ ...entry, title: undefined }],
    'empty category': [{ ...entry, category: '  ' }],
    'missing description': [{ ...entry, description: undefined }],
    'evidence not a string': [{ ...entry, evidence: 42 }],
    'routes missing': [{ ...entry, routes: undefined }],
    'routes not strings': [{ ...entry, routes: [1] }],
    'routes a string': [{ ...entry, routes: 'GET /v1' }],
    'duplicate id': [entry, { ...entry }],
  };
  for (const id of ['', 'Balance', '../balance', 'a/b', 'a b', 'a_b', 'a?b', 'a%2fb', 'é', 'x'.repeat(81), 7, null]) {
    invalid[`unsafe id ${JSON.stringify(id)}`] = [{ ...entry, id }];
  }
  for (const [name, body] of Object.entries(invalid)) {
    await t.test(name, async () => {
      assert.throws(() => validateCatalog(body), InvalidCatalogError);
      const { api, calls } = fakeFetch(reply(200, OK_SESSION), reply(200, body));
      assert.ok((await api.openConsole().catch((e) => e)) instanceof InvalidCatalogError);
      assert.equal(calls.length, 2);
    });
  }
  await t.test('catalog that is not JSON', async () => {
    const { api } = fakeFetch(reply(200, OK_SESSION), reply(200, '[{'));
    assert.ok((await api.openConsole().catch((e) => e)) instanceof InvalidCatalogError);
  });
});

test('valid catalog keeps only the known fields', () => {
  const [workflow] = validateCatalog([{ ...CATALOG[0], extra: '<script>', href: 'https://example.com' }]);
  assert.deepEqual(Object.keys(workflow).sort(), ['category', 'description', 'evidence', 'id', 'kind', 'routes', 'title']);
  assert.ok(Object.isFrozen(workflow));
});

// --- actions --------------------------------------------------------------

test('read sends exactly one POST with {"confirm":false}', async () => {
  for (const options of [undefined, {}, { confirm: true }]) {
    const { api, calls } = fakeFetch(reply(200, { status: 'ok', evidence: 'balance 500' }));
    const result = await api.performAction(byId('balance'), options);
    assert.deepEqual({ ...result }, { status: 'ok', evidence: 'balance 500' });
    assert.equal(calls.length, 1);
    const [call] = calls;
    assert.equal(call.path, `${ACTIONS_PATH}balance`);
    assert.equal(call.init.method, 'POST');
    assert.equal(call.init.headers['Content-Type'], 'application/json');
    assert.equal(call.init.redirect, 'error');
    assert.equal(call.init.credentials, 'same-origin');
    assert.deepEqual(call.body, { confirm: false });
  }
});

test('confirmed write sends exactly one POST with {"confirm":true}', async () => {
  const { api, calls } = fakeFetch(reply(200, { status: 'simulated', evidence: 'ledger +100' }));
  const result = await api.performAction(byId('grant-credits'), { confirm: true });
  assert.equal(result.status, 'simulated');
  assert.equal(calls.length, 1);
  assert.equal(calls[0].path, `${ACTIONS_PATH}grant-credits`);
  assert.deepEqual(calls[0].body, { confirm: true });
});

test('write without explicit confirmation is refused with zero POSTs', async () => {
  for (const options of [undefined, {}, { confirm: false }, { confirm: 'true' }, { confirm: 1 }]) {
    const { api, calls } = fakeFetch();
    const error = await api.performAction(byId('grant-credits'), options).catch((e) => e);
    assert.ok(error instanceof RequestRefusedError, JSON.stringify(options));
    assert.equal(calls.length, 0);
  }
});

test('protocol and blocked workflows are refused with zero requests', async () => {
  for (const id of ['stripe-webhook', 'live-refund']) {
    for (const options of [undefined, { confirm: true }]) {
      const { api, calls } = fakeFetch();
      assert.ok((await api.performAction(byId(id), options).catch((e) => e)) instanceof RequestRefusedError);
      assert.equal(calls.length, 0);
    }
  }
});

test('actions with an unsafe id are refused with zero requests', async () => {
  for (const id of ['../session', 'a/b', 'BAL', '', undefined]) {
    const { api, calls } = fakeFetch();
    const error = await api.performAction({ ...byId('balance'), id }).catch((e) => e);
    assert.ok(error instanceof RequestRefusedError, String(id));
    assert.equal(calls.length, 0);
  }
  const { api, calls } = fakeFetch();
  assert.ok((await api.performAction(null).catch((e) => e)) instanceof RequestRefusedError);
  assert.equal(calls.length, 0);
});

test('no automatic retry after an action failure', async (t) => {
  const cases = [
    ['network failure', networkFailure(), UncertainResultError],
    ['HTTP 500', reply(500, {}), UncertainResultError],
    ['HTTP 502', reply(502, {}), UncertainResultError],
    ['redirected', () => Object.assign(json(200, { status: 'ok', evidence: '' }), { redirected: true }), UncertainResultError],
    ['malformed body', reply(200, { ok: true }), UncertainResultError],
    ['not JSON', reply(200, 'done'), UncertainResultError],
    ['HTTP 409', reply(409, {}), RejectedError],
    ['HTTP 429', reply(429, {}), RejectedError],
  ];
  for (const [name, handler, ErrorType] of cases) {
    await t.test(name, async () => {
      for (const [id, options] of [['balance', undefined], ['grant-credits', { confirm: true }]]) {
        const { api, calls } = fakeFetch(handler);
        const error = await api.performAction(byId(id), options).catch((e) => e);
        assert.ok(error instanceof ErrorType, `${id}: got ${error?.name}`);
        assert.equal(locksConsole(error), false);
        assert.equal(calls.length, 1, 'exactly one request, no retry and no session re-check');
      }
    });
  }
});

test('action 401 locks immediately without re-checking or retrying', async () => {
  const { api, calls } = fakeFetch(reply(401, {}));
  const error = await api.performAction(byId('grant-credits'), { confirm: true }).catch((e) => e);
  assert.ok(error instanceof UnauthorizedError);
  assert.equal(error.status, 401);
  assert.equal(locksConsole(error), true);
  assert.equal(calls.length, 1);
  assert.deepEqual(describeFailure(error), { lock: true });
});

test('action 403 re-checks the session once and never retries the action', async () => {
  const { api, calls } = fakeFetch(reply(403, {}), reply(200, OK_SESSION));
  const error = await api.performAction(byId('balance')).catch((e) => e);
  assert.ok(error instanceof ForbiddenError);
  assert.equal(error.status, 403);
  assert.equal(error.sessionRechecked, true);
  assert.equal(locksConsole(error), false);
  assert.deepEqual(calls.map((call) => [call.init.method, call.path]), [
    ['POST', `${ACTIONS_PATH}balance`],
    ['GET', SESSION_PATH],
  ]);
  assert.deepEqual(describeFailure(error), { tone: 'denied', text: MESSAGES.denied });
});

test('action 403 with an invalid session on re-check locks', async () => {
  for (const [handler, ErrorType] of [
    [reply(401, {}), UnauthorizedError],
    [reply(200, { ...OK_SESSION, operatorAuthorized: false }), SessionRejectedError],
    [networkFailure(), SessionRejectedError],
  ]) {
    const { api, calls } = fakeFetch(reply(403, {}), handler);
    const error = await api.performAction(byId('grant-credits'), { confirm: true }).catch((e) => e);
    assert.ok(error instanceof ErrorType);
    assert.equal(locksConsole(error), true);
    assert.equal(posts(calls).length, 1);
    assert.equal(calls.length, 2);
  }
});

test('401 and 403 are surfaced distinctly', async () => {
  const e401 = await fakeFetch(reply(401, {})).api.performAction(byId('balance')).catch((e) => e);
  const e403 = await fakeFetch(reply(403, {}), reply(200, OK_SESSION)).api.performAction(byId('balance')).catch((e) => e);
  assert.ok(e401 instanceof UnauthorizedError && !(e401 instanceof ForbiddenError));
  assert.ok(e403 instanceof ForbiddenError && !(e403 instanceof UnauthorizedError));
  assert.notDeepEqual(describeFailure(e401), describeFailure(e403));
});

// --- app.js state ---------------------------------------------------------

test('uncertain and rejected failures show the documented messages', () => {
  assert.deepEqual(describeFailure(new UncertainResultError('x')), {
    tone: 'uncertain',
    text: 'No verified result. Check fixture evidence before running again. The request was not retried.',
  });
  assert.equal(describeFailure(new RejectedError('x', { status: 409 })).tone, 'rejected');
  assert.equal(describeFailure(new RequestRefusedError('Refused.')).tone, 'refused');
});

test('filter matches title, id, category and description, and kind', () => {
  const ids = (query, kind) => filterWorkflows(CATALOG, query, kind).map((w) => w.id);
  assert.deepEqual(ids('', ''), CATALOG.map((w) => w.id));
  assert.deepEqual(ids('GRANT', ''), ['grant-credits']);
  assert.deepEqual(ids('payments', ''), ['stripe-webhook', 'live-refund']);
  assert.deepEqual(ids('webhooks are', ''), ['stripe-webhook']);
  assert.deepEqual(ids('live-refund', ''), ['live-refund']);
  assert.deepEqual(ids('credit', 'write'), ['grant-credits']);
  assert.deepEqual(ids('nothing matches', ''), []);
  assert.equal(countText(2, 4), '2 of 4 workflows shown.');
});

test('write confirmation is consumed by each attempt', () => {
  let state = actionsReducer(initialActions, { type: 'confirm', id: 'grant-credits', checked: true });
  assert.equal(getCard(state, 'grant-credits').confirmed, true);
  state = actionsReducer(state, { type: 'start', id: 'grant-credits', kind: 'write' });
  assert.equal(getCard(state, 'grant-credits').confirmed, false);
  assert.equal(getCard(state, 'grant-credits').pending, true);
  assert.equal(actionsReducer(state, { type: 'confirm', id: 'grant-credits', checked: true }), state, 'no confirming while pending');
  state = actionsReducer(state, { type: 'failure', id: 'grant-credits', tone: 'uncertain', text: MESSAGES.uncertain });
  assert.equal(getCard(state, 'grant-credits').confirmed, false);
  assert.equal(getCard(state, 'grant-credits').pending, false);
  assert.equal(getCard(state, 'constructor').pending, false, 'ids are looked up as own keys only');
});

test('a successful write marks shown and in-flight reads stale', () => {
  const ok = { status: 'ok', evidence: 'balance 500' };
  let state = initialActions;
  state = actionsReducer(state, { type: 'start', id: 'balance', kind: 'read' });
  state = actionsReducer(state, { type: 'success', id: 'balance', kind: 'read', result: ok });
  assert.equal(getCard(state, 'balance').result.text, 'ok — balance 500');
  state = actionsReducer(state, { type: 'start', id: 'account', kind: 'read' }); // in flight

  state = actionsReducer(state, { type: 'start', id: 'grant-credits', kind: 'write' });
  state = actionsReducer(state, {
    type: 'success',
    id: 'grant-credits',
    kind: 'write',
    result: { status: 'simulated', evidence: 'ledger +100' },
  });
  assert.equal(getCard(state, 'grant-credits').result.text, 'simulated — ledger +100');
  assert.equal(getCard(state, 'balance').result.text, MESSAGES.stale);
  assert.equal(getCard(state, 'account').result.text, MESSAGES.stale);
  assert.equal(MESSAGES.stale, 'Stale after a write — run the readback again.');

  // The read that was in flight during the write can only show as stale.
  state = actionsReducer(state, { type: 'success', id: 'account', kind: 'read', result: ok });
  assert.equal(getCard(state, 'account').result.tone, 'stale');
  assert.equal(getCard(state, 'account').pending, false);

  // A read started after the write shows its result.
  state = actionsReducer(state, { type: 'start', id: 'balance', kind: 'read' });
  state = actionsReducer(state, { type: 'success', id: 'balance', kind: 'read', result: ok });
  assert.equal(getCard(state, 'balance').result.tone, 'ok');

  assert.equal(actionsReducer(state, { type: 'reset' }), initialActions);
});

// --- build integrity ------------------------------------------------------

function readJsonFile(rel) {
  return JSON.parse(fs.readFileSync(path.join(ROOT, rel), 'utf8'));
}

test('build: vendored files match provenance, and tampering is detected', () => {
  const provenance = readJsonFile('vendor/provenance.json');
  const verified = verifyVendor(path.join(ROOT, 'vendor'), provenance);
  assert.ok(verified.has('react/react.production.min.js'));
  assert.ok(verified.has('react-dom/react-dom.production.min.js'));

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'operator-vendor-'));
  try {
    fs.cpSync(path.join(ROOT, 'vendor'), tmp, { recursive: true });
    const target = path.join(tmp, 'react', 'react.production.min.js');
    fs.appendFileSync(target, '\n');
    assert.throws(() => verifyVendor(tmp, provenance), (error) => error instanceof BuildError && /sha512 mismatch/.test(error.message));
    fs.rmSync(target);
    assert.throws(() => verifyVendor(tmp, provenance), /missing/);
    fs.symlinkSync(path.join(ROOT, 'vendor', 'react', 'react.production.min.js'), target);
    assert.throws(() => verifyVendor(tmp, provenance), /symlinks are refused/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }

  const unsafe = structuredClone(provenance);
  unsafe.packages.react.files[0].path = 'react/../../package.json';
  assert.throws(() => verifyVendor(path.join(ROOT, 'vendor'), unsafe), /unsafe path/);
});

test('build: the Inter fonts are vendored with provenance and stay in their directory', () => {
  const provenance = readJsonFile('vendor/provenance.json');
  const inter = provenance.packages['@fontsource/inter'];
  assert.equal(inter.version, '5.3.1');
  assert.equal(inter.dir, 'fontsource-inter');
  const verified = verifyVendor(path.join(ROOT, 'vendor'), provenance);
  for (const name of INTER_FONTS) {
    assert.ok(verified.has(`fontsource-inter/${name}`), name);
  }
  assert.ok(verified.has('fontsource-inter/LICENSE'));

  const escaped = structuredClone(provenance);
  escaped.packages['@fontsource/inter'].files[0].path = 'react/LICENSE';
  assert.throws(() => verifyVendor(path.join(ROOT, 'vendor'), escaped), /outside vendor\/fontsource-inter/);
  const badDir = structuredClone(provenance);
  badDir.packages['@fontsource/inter'].dir = '../fonts';
  assert.throws(() => verifyVendor(path.join(ROOT, 'vendor'), badDir), /no safe vendor directory/);
});

test('build: the CSP must allow fonts only from self', () => {
  const html = fs.readFileSync(path.join(ROOT, 'src', 'index.html'), 'utf8');
  assert.match(html, /font-src 'self'/);
  assert.throws(() => checkIndexHtml(html.replace("font-src 'self'; ", '')), /lacks font-src 'self'/);
});

test('build: style.css may load only the vendored Inter faces', () => {
  const css = fs.readFileSync(path.join(ROOT, 'src', 'assets', 'style.css'), 'utf8');
  checkStyles(css);
  const bad = {
    'external url': `${css}\n.x { background: url(https://cdn.example/x.png); }`,
    'absolute url text': `${css}\n/* see https://example.com */`,
    import: `@import './other.css';\n${css}`,
    'unknown asset': `${css}\n.x { background: url(./logo.png); }`,
    'absolute path': `${css}\n.x { background: url(/operator/assets/inter-latin-400-normal.woff2); }`,
    'missing face': css.replace('./inter-latin-700-normal.woff2', './inter-latin-600-normal.woff2'),
  };
  for (const [name, variant] of Object.entries(bad)) {
    assert.notEqual(variant, css, name);
    assert.throws(() => checkStyles(variant), BuildError, name);
  }
});

test('build: package pins must equal provenance versions', () => {
  const pkg = readJsonFile('package.json');
  const lock = readJsonFile('package-lock.json');
  const provenance = readJsonFile('vendor/provenance.json');
  checkDependencyPins(pkg, lock, provenance);
  assert.throws(
    () => checkDependencyPins({ ...pkg, dependencies: { ...pkg.dependencies, react: '^18.3.1' } }, lock, provenance),
    /package\.json pins react/,
  );
  assert.throws(
    () => checkDependencyPins({ ...pkg, dependencies: { ...pkg.dependencies, lodash: '4.17.21' } }, lock, provenance),
    /differ from/,
  );
});

test('build: index.html must load only the allowlisted assets, no inline code', () => {
  const html = fs.readFileSync(path.join(ROOT, 'src', 'index.html'), 'utf8');
  checkIndexHtml(html);
  const appTag = '<script type="module" src="/operator/assets/app.js"></script>';
  const bad = {
    'inline script': html.replace(appTag, `${appTag}<script>alert(1)</script>`),
    'inline style': html.replace('<div id="root">', '<style>body{}</style><div id="root">'),
    'style attribute': html.replace('<div id="root">', '<div id="root" style="color:red">'),
    'missing root': html.replace('<div id="root"></div>', ''),
    'app not a module': html.replace(appTag, '<script src="/operator/assets/app.js"></script>'),
    'external script': html.replace(
      '/operator/assets/react.production.min.js',
      'https://unpkg.com/react@18.3.1/umd/react.production.min.js',
    ),
  };
  for (const [name, variant] of Object.entries(bad)) {
    assert.notEqual(variant, html, name);
    assert.throws(() => checkIndexHtml(variant), BuildError, name);
  }
  assert.throws(() => checkModules({ 'app.js': "import x from '/operator/assets/api.js';", 'api.js': '' }), BuildError);
});

// --- live mode ---------------------------------------------------------------

const LIVE_SESSION = { mode: 'live', identityVerified: true, operatorAuthorized: true, identityId: '33333333-3333-4333-8333-333333333333' };
const TOKEN = 'eyJhbGciOiJFZERTQSJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJl';

test('live: a live session passes and reports its mode', async () => {
  const { api, calls } = fakeFetch(reply(200, LIVE_SESSION));
  const session = await api.checkSession();
  assert.equal(session.mode, 'live');
  assert.equal(session.identityVerified, true);
  assert.equal(session.operatorAuthorized, true);
  assert.ok(Object.isFrozen(session));
  assert.equal(calls.length, 1);
  assert.equal(calls[0].init.headers.Authorization, undefined);
});

test('live: action links are accepted only for Stripe-hosted https pages', async () => {
  for (const url of ['https://checkout.stripe.com/c/pay/cs_live_x', 'https://billing.stripe.com/p/session/live_x']) {
    assert.equal(verifiedStripeUrl(url), url);
    const { api } = fakeFetch(reply(200, { status: 'ok', evidence: 'e', mode: 'live', url }));
    const result = await api.runAction({ id: 'live-credit-purchase', kind: 'write' }, { confirm: true });
    assert.equal(result.url, url);
  }
  for (const url of [
    'http://checkout.stripe.com/c/pay/x',
    'https://checkout.stripe.com.evil.test/x',
    'https://evil.test/checkout.stripe.com/',
    'https://user@checkout.stripe.com/x',
    'https://checkout.stripe.com:443/x',
    'https://checkout.stripe.com:8443/x',
    'javascript:alert(1)',
    'https://stripe.com/x',
    '',
    42,
    null,
    ['https://checkout.stripe.com/x'],
  ]) {
    assert.equal(verifiedStripeUrl(url), null, String(url));
    const { api } = fakeFetch(reply(200, { status: 'ok', evidence: 'e', url }));
    const error = await api.runAction({ id: 'live-credit-purchase', kind: 'write' }, { confirm: true }).catch((e) => e);
    assert.ok(error instanceof UncertainResultError, String(url));
  }
  // No url at all: a plain result.
  const { api } = fakeFetch(reply(200, { status: 'ok', evidence: 'e', mode: 'live' }));
  const plain = await api.runAction({ id: 'live-account', kind: 'read' });
  assert.equal(Object.hasOwn(plain, 'url'), false);
  assert.equal(stripeLink('https://evil.test/'), null);
  assert.equal(stripeLink('https://billing.stripe.com/p/x').host, 'billing.stripe.com');
});

test('live: server refusal messages are carried as plain text', async () => {
  const { api } = fakeFetch(reply(503, { error: 'frontend_url_unavailable', message: 'FRONTEND_URL is not configured.' }));
  const error = await api.runAction({ id: 'live-credit-purchase', kind: 'write' }, { confirm: true }).catch((e) => e);
  assert.ok(error instanceof UncertainResultError);
  assert.equal(error.serverMessage, 'FRONTEND_URL is not configured.');
  const failure = describeFailure(error, 'live');
  assert.match(failure.text, /FRONTEND_URL is not configured\./);
  const { api: api2 } = fakeFetch(reply(409, { error: 'already_subscribed', message: 'x'.repeat(301) }));
  const long = await api2.runAction({ id: 'live-pro-subscription', kind: 'write' }, { confirm: true }).catch((e) => e);
  assert.ok(long instanceof RejectedError);
  assert.equal(long.serverMessage, null);
  assert.match(describeFailure(long, 'live').text, /Rejected by the server \(HTTP 409\)/);
});

test('live: signIn sends exactly one bearer POST and validates the answer', async () => {
  const { api, calls } = fakeFetch(reply(200, LIVE_SESSION));
  const session = await api.signIn(`  ${TOKEN} `);
  assert.equal(session.mode, 'live');
  assert.equal(calls.length, 1);
  assert.equal(calls[0].path, SESSION_PATH);
  assert.equal(calls[0].init.method, 'POST');
  assert.equal(calls[0].init.headers.Authorization, `Bearer ${TOKEN}`);
  assert.equal(calls[0].init.body, undefined);
  assert.equal(calls[0].init.redirect, 'error');
  assert.equal(calls[0].init.credentials, 'same-origin');

  for (const [status, body, ErrorType, text] of [
    [401, { error: 'not_signed_in' }, UnauthorizedError, SIGN_IN_MESSAGES.unauthorized],
    [403, { error: 'not_an_operator' }, SessionRejectedError, SIGN_IN_MESSAGES.notOperator],
    [503, { error: 'sign_in_unavailable' }, SessionRejectedError, SIGN_IN_MESSAGES.unavailable],
    [200, { ...LIVE_SESSION, operatorAuthorized: false }, SessionRejectedError, SIGN_IN_MESSAGES.failed],
  ]) {
    const { api: one, calls: sent } = fakeFetch(reply(status, body));
    const error = await one.signIn(TOKEN).catch((e) => e);
    assert.ok(error instanceof ErrorType, `${status}`);
    assert.equal(sent.length, 1);
    assert.ok(!String(error.message).includes(TOKEN));
    assert.equal(signInFailureText(error), text);
  }

  for (const bad of ['', '   ', 'not-a-token', 'a.b', 'a.b.c.d', 'a.b.c d', 'a.b\n.c', 'x'.repeat(8193), null, 42, {}]) {
    const { api: none, calls: sent } = fakeFetch();
    const error = await none.signIn(bad).catch((e) => e);
    assert.ok(error instanceof RequestRefusedError, String(bad).slice(0, 20));
    assert.equal(sent.length, 0);
    assert.equal(signInFailureText(error), SIGN_IN_MESSAGES.refused);
  }
});

test('live: signOut sends one DELETE', async () => {
  const { api, calls } = fakeFetch(() => new Response(null, { status: 204 }));
  await api.signOut();
  assert.deepEqual(calls.map((c) => [c.init.method, c.path]), [['DELETE', SESSION_PATH]]);
  assert.equal(calls[0].init.headers.Authorization, undefined);
  const { api: failing } = fakeFetch(reply(500, {}));
  assert.ok((await failing.signOut().catch((e) => e)) instanceof UncertainResultError);
});

test('live: labels and messages follow the session mode', () => {
  assert.equal(labelsFor('live'), LIVE_KIND_LABELS);
  assert.equal(labelsFor('fixture'), KIND_LABELS);
  assert.equal(labelsFor(undefined), KIND_LABELS);
  assert.equal(LIVE_KIND_LABELS.read, 'Live readback');
  assert.equal(LIVE_KIND_LABELS.write, 'Live action');
  assert.equal(messagesFor('live'), LIVE_MESSAGES);
  assert.equal(messagesFor('fixture'), MESSAGES);
  assert.equal(LIVE_MESSAGES.modeBanner, 'Mode: LIVE');
  assert.equal(MESSAGES.modeBanner, 'Mode: FIXTURE');
  assert.match(LIVE_MESSAGES.notice, /Real money moves/);
  assert.ok(!/fixture/i.test(LIVE_MESSAGES.notice + LIVE_MESSAGES.denied + LIVE_MESSAGES.uncertain + LIVE_MESSAGES.pendingWrite));
  assert.ok(!/fixture/i.test(MESSAGES.loading));
  assert.match(confirmLabel('live', 'Buy credits'), /^Confirm live action .*: Buy credits$/);
  assert.equal(confirmLabel('fixture', 'Grant'), 'Confirm fixture simulation: Grant');
  const denied = describeFailure(new ForbiddenError('x', { sessionRechecked: true }), 'live');
  assert.equal(denied.text, LIVE_MESSAGES.denied);
});
