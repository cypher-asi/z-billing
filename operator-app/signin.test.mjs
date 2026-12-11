// Offline tests for zero sign in on the operator console: node --test signin.test.mjs
//
// startConsole() is driven with a scripted fake fetch (every request is
// recorded, running past the script fails) and a fake localStorage holding
// zauth's `zid.session`, so each case asserts exactly what was sent and
// which screen the console lands on. The redirect flow itself runs on the
// server (crates/z-billing-service/tests/operator_sign_in.rs); here only the
// console's side is covered: the options check and the result notices.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  SESSION_PATH,
  SIGN_IN_OPTIONS_PATH,
  SIGN_IN_RESULTS,
  SIGN_IN_START_PATH,
  WORKFLOWS_PATH,
  ZID_EXPIRY_MARGIN_MS,
  ZID_SESSION_KEY,
  accessTokenFromInput,
  clearZidSession,
  createOperatorApi,
  isZidSession,
  parseZidSession,
  readZidSession,
} from './src/assets/api.js';
import {
  DISPLAY_NAME,
  SIGN_IN_MESSAGES,
  SIGN_IN_RESULT_PARAM,
  lockedPhase,
  signInResultNotice,
  startConsole,
} from './src/assets/app.js';

const NOW = 1_800_000_000_000;
const TOKEN = 'eyJhbGciOiJFZERTQSIsImtpZCI6ImtleV9lcG9jaF8xIn0.eyJzdWIiOiJ4In0.c2lnbmF0dXJl';
const LIVE_SESSION = {
  mode: 'live',
  identityVerified: true,
  operatorAuthorized: true,
  identityId: '33333333-3333-4333-8333-333333333333',
};
const CATALOG = [
  {
    id: 'live-account',
    title: 'Account',
    category: 'Account',
    kind: 'read',
    description: 'Plan and balance.',
    evidence: 'operator_console.rs',
    routes: ['POST /operator/api/actions/live-account'],
  },
];

/** zauth's stored session (web/src/session/storage.ts), as JSON. */
function zidSession(overrides = {}) {
  return JSON.stringify({
    accessToken: TOKEN,
    refreshToken: 'refresh-token',
    sessionId: '11111111-1111-4111-8111-111111111111',
    machineId: '22222222-2222-4222-8222-222222222222',
    expiresAt: NOW + 10 * 60_000,
    method: 'email',
    signedInAt: NOW - 60_000,
    ...overrides,
  });
}

/** A Storage stand-in that records every call. */
function fakeStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  const log = [];
  return {
    log,
    data,
    getItem(key) {
      log.push(['getItem', key]);
      return data.has(key) ? data.get(key) : null;
    },
    setItem(key, value) {
      log.push(['setItem', key]);
      data.set(key, String(value));
    },
    removeItem(key) {
      log.push(['removeItem', key]);
      data.delete(key);
    },
  };
}

const throwingStorage = {
  getItem() {
    throw new Error('SecurityError: access denied');
  },
  removeItem() {
    throw new Error('SecurityError: access denied');
  },
};

function json(status, body) {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
}

function fakeFetch(...script) {
  const calls = [];
  const fetch = async (path, init) => {
    calls.push({ path, method: init?.method, headers: init?.headers ?? {} });
    const next = script[calls.length - 1];
    if (!next) throw new Error(`unexpected request #${calls.length}: ${init?.method} ${path}`);
    return next(path, init);
  };
  return { calls, api: createOperatorApi(fetch) };
}

const reply = (status, body) => () => json(status, body);
const NOT_SIGNED_IN = reply(401, { error: 'not_signed_in', identityVerified: false, operatorAuthorized: false });
const NOT_OPERATOR = reply(403, { error: 'not_an_operator', identityVerified: true, operatorAuthorized: false });
const UNAVAILABLE = reply(503, { error: 'sign_in_unavailable', identityVerified: false, operatorAuthorized: false });

const OPTIONS_OFF = reply(200, { redirect: false });
const OPTIONS_ON = reply(200, { redirect: true });
const OPTIONS_GET = `GET ${SIGN_IN_OPTIONS_PATH}`;

const summary = (calls) => calls.map((call) => `${call.method} ${call.path}`);
const bearerCalls = (calls) => calls.filter((call) => 'Authorization' in call.headers);
const start = (api, storage) => startConsole(api, { storage, now: () => NOW });

// --- the stored session -----------------------------------------------------

test('zid.session is read with zauth key and shape', () => {
  assert.equal(ZID_SESSION_KEY, 'zid.session');
  assert.equal(isZidSession(JSON.parse(zidSession())), true);
  // signedInAt is optional, as in zauth.
  const { signedInAt, ...withoutSignedInAt } = JSON.parse(zidSession());
  assert.equal(typeof signedInAt, 'number');
  assert.equal(isZidSession(withoutSignedInAt), true);
  for (const field of ['accessToken', 'refreshToken', 'sessionId', 'machineId']) {
    assert.equal(isZidSession({ ...JSON.parse(zidSession()), [field]: 1 }), false, field);
  }
  assert.equal(isZidSession({ ...JSON.parse(zidSession()), expiresAt: '1800000000000' }), false);
  assert.equal(isZidSession([]), false);
  assert.equal(isZidSession(null), false);

  const storage = fakeStorage({ [ZID_SESSION_KEY]: zidSession() });
  assert.deepEqual(readZidSession(storage, NOW), { status: 'present', accessToken: TOKEN, expiresAt: NOW + 600_000 });
  assert.deepEqual(storage.log, [['getItem', 'zid.session']], 'reading never writes');
});

test('zid.session: absent, expired and invalid values are classified', () => {
  assert.equal(readZidSession(fakeStorage(), NOW).status, 'absent');
  assert.equal(readZidSession(fakeStorage({ [ZID_SESSION_KEY]: '' }), NOW).status, 'absent');
  assert.equal(readZidSession(null, NOW).status, 'absent');
  assert.equal(readZidSession(throwingStorage, NOW).status, 'absent');

  assert.equal(parseZidSession(zidSession({ expiresAt: NOW - 1 }), NOW).status, 'expired');
  assert.equal(parseZidSession(zidSession({ expiresAt: NOW + ZID_EXPIRY_MARGIN_MS }), NOW).status, 'expired');
  assert.equal(parseZidSession(zidSession({ expiresAt: NOW + ZID_EXPIRY_MARGIN_MS + 1 }), NOW).status, 'present');

  for (const raw of [
    '{not json',
    '"just a string"',
    '[]',
    zidSession({ accessToken: 'not-a-jwt' }),
    zidSession({ accessToken: `${TOKEN} extra` }),
    zidSession({ refreshToken: undefined }),
    zidSession({ expiresAt: null }),
    'x'.repeat(40_000),
  ]) {
    assert.equal(parseZidSession(raw, NOW).status, 'invalid', raw.slice(0, 40));
  }
});

test('pasted input: a raw token or a whole zid.session value', () => {
  assert.deepEqual(accessTokenFromInput(`  ${TOKEN}\n`, NOW), { status: 'present', accessToken: TOKEN });
  assert.equal(accessTokenFromInput(zidSession(), NOW).accessToken, TOKEN);
  assert.equal(accessTokenFromInput(zidSession({ expiresAt: NOW - 1 }), NOW).status, 'expired');
  assert.equal(accessTokenFromInput('{"accessToken":1}', NOW).status, 'invalid');
  assert.equal(accessTokenFromInput('hello', NOW).status, 'invalid');
  assert.equal(accessTokenFromInput('', NOW).status, 'invalid');
  assert.equal(accessTokenFromInput(undefined, NOW).status, 'invalid');
});

test('sign-out clears zid.session in this origin, and a refusing storage is survived', () => {
  const storage = fakeStorage({ [ZID_SESSION_KEY]: zidSession(), other: 'kept' });
  assert.equal(clearZidSession(storage), true);
  assert.equal(storage.data.has(ZID_SESSION_KEY), false);
  assert.equal(storage.data.get('other'), 'kept');
  assert.deepEqual(storage.log, [['removeItem', 'zid.session']]);
  assert.equal(clearZidSession(throwingStorage), false);
  assert.equal(clearZidSession(null), true);
});

// --- startConsole: what is sent and where the console lands -----------------

test('cookie session already valid: ready, storage never read', async () => {
  const { api, calls } = fakeFetch(reply(200, LIVE_SESSION), reply(200, CATALOG));
  const storage = fakeStorage({ [ZID_SESSION_KEY]: zidSession() });
  const phase = await start(api, storage);
  assert.equal(phase.name, 'ready');
  assert.equal(phase.via, 'cookie');
  assert.equal(phase.mode, 'live');
  assert.equal(phase.workflows.length, 1);
  assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, `GET ${WORKFLOWS_PATH}`]);
  assert.deepEqual(bearerCalls(calls), []);
  assert.deepEqual(storage.log, []);
});

test('token present: signs in with no prompt, one bearer POST, never written back', async () => {
  const { api, calls } = fakeFetch(NOT_SIGNED_IN, reply(200, LIVE_SESSION), reply(200, CATALOG));
  const storage = fakeStorage({ [ZID_SESSION_KEY]: zidSession() });
  const phase = await start(api, storage);
  assert.equal(phase.name, 'ready');
  assert.equal(phase.via, 'zid.session');
  assert.equal(phase.mode, 'live');
  assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, `POST ${SESSION_PATH}`, `GET ${WORKFLOWS_PATH}`]);
  const bearer = bearerCalls(calls);
  assert.equal(bearer.length, 1);
  assert.equal(bearer[0].headers.Authorization, `Bearer ${TOKEN}`);
  assert.deepEqual(storage.log, [['getItem', 'zid.session']]);
});

test('token absent: the sign-in screen with no notice, nothing posted', async () => {
  const { api, calls } = fakeFetch(NOT_SIGNED_IN, OPTIONS_OFF);
  const phase = await start(api, fakeStorage());
  assert.deepEqual(phase, lockedPhase());
  assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, OPTIONS_GET]);
});

test('no storage at all (or storage refused): the sign-in screen, nothing posted', async () => {
  for (const storage of [null, throwingStorage]) {
    const { api, calls } = fakeFetch(NOT_SIGNED_IN, OPTIONS_OFF);
    assert.deepEqual(await start(api, storage), lockedPhase());
    assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, OPTIONS_GET]);
  }
});

test('token expired: the sign-in screen says so, nothing posted', async () => {
  const { api, calls } = fakeFetch(NOT_SIGNED_IN, OPTIONS_OFF);
  const storage = fakeStorage({ [ZID_SESSION_KEY]: zidSession({ expiresAt: NOW - 1 }) });
  const phase = await start(api, storage);
  assert.equal(phase.name, 'locked');
  assert.deepEqual(phase.notice, { tone: 'warning', text: SIGN_IN_MESSAGES.expired });
  assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, OPTIONS_GET]);
  assert.deepEqual(storage.log, [['getItem', 'zid.session']], 'an expired session is left for zauth to refresh');
});

test('token malformed or not zauth shape: the sign-in screen, nothing posted', async () => {
  for (const raw of ['{oops', zidSession({ accessToken: 'nope' }), JSON.stringify({ accessToken: TOKEN })]) {
    const { api, calls } = fakeFetch(NOT_SIGNED_IN, OPTIONS_OFF);
    assert.deepEqual(await start(api, fakeStorage({ [ZID_SESSION_KEY]: raw })), lockedPhase(), raw);
    assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, OPTIONS_GET], raw);
  }
});

test('token rejected by zero sign in (401): the sign-in screen with the reason', async () => {
  const { api, calls } = fakeFetch(NOT_SIGNED_IN, NOT_SIGNED_IN, OPTIONS_OFF);
  const phase = await start(api, fakeStorage({ [ZID_SESSION_KEY]: zidSession() }));
  assert.equal(phase.name, 'locked');
  assert.deepEqual(phase.notice, { tone: 'error', text: SIGN_IN_MESSAGES.unauthorized });
  assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, `POST ${SESSION_PATH}`, OPTIONS_GET]);
});

test('signed in but not an operator (403): the sign-in screen says so, no catalog', async () => {
  const { api, calls } = fakeFetch(NOT_SIGNED_IN, NOT_OPERATOR, OPTIONS_OFF);
  const phase = await start(api, fakeStorage({ [ZID_SESSION_KEY]: zidSession() }));
  assert.equal(phase.name, 'locked');
  assert.deepEqual(phase.notice, { tone: 'error', text: SIGN_IN_MESSAGES.notOperator });
  assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, `POST ${SESSION_PATH}`, OPTIONS_GET]);
});

test('zero sign in unavailable (503): the sign-in screen says so, not retried', async () => {
  const { api, calls } = fakeFetch(NOT_SIGNED_IN, UNAVAILABLE, OPTIONS_OFF);
  const phase = await start(api, fakeStorage({ [ZID_SESSION_KEY]: zidSession() }));
  assert.equal(phase.name, 'locked');
  assert.deepEqual(phase.notice, { tone: 'error', text: SIGN_IN_MESSAGES.unavailable });
  assert.equal(calls.length, 3);
});

test('a cookie session that is not an operator still tries the stored session once', async () => {
  const { api, calls } = fakeFetch(NOT_OPERATOR, NOT_OPERATOR, OPTIONS_OFF);
  const phase = await start(api, fakeStorage({ [ZID_SESSION_KEY]: zidSession() }));
  assert.equal(phase.notice.text, SIGN_IN_MESSAGES.notOperator);
  assert.equal(bearerCalls(calls).length, 1);
});

test('the catalog failing after an automatic sign-in is shown, not retried', async () => {
  const { api, calls } = fakeFetch(NOT_SIGNED_IN, reply(200, LIVE_SESSION), reply(500, { message: 'boom' }));
  const phase = await start(api, fakeStorage({ [ZID_SESSION_KEY]: zidSession() }));
  assert.equal(phase.name, 'unavailable');
  assert.match(phase.text, /not retried/);
  assert.equal(calls.length, 3);
});

test('a network failure locks; the stored session is tried once and nothing is retried', async () => {
  const down = () => {
    throw new TypeError('fetch failed');
  };
  const { api, calls } = fakeFetch(down, down, down);
  const phase = await start(api, fakeStorage({ [ZID_SESSION_KEY]: zidSession() }));
  assert.deepEqual(phase, lockedPhase({ tone: 'error', text: SIGN_IN_MESSAGES.failed }, false));
  assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, `POST ${SESSION_PATH}`, OPTIONS_GET]);
});

// --- the redirect flow (authorization code with PKCE, run by the server) ----

test('sign-in options: only exactly {"redirect": true} offers the redirect', async () => {
  const cases = [
    [reply(200, { redirect: true }), true],
    [reply(200, { redirect: false }), false],
    [reply(200, { redirect: 'true' }), false],
    [reply(200, { redirect: true, extra: 1 }), false],
    [reply(200, [true]), false],
    [() => new Response('not json', { status: 200 }), false],
    [reply(404, { error: 'not_found' }), false],
    [reply(503, {}), false],
    [
      () => {
        throw new TypeError('fetch failed');
      },
      false,
    ],
  ];
  for (const [answer, expected] of cases) {
    const { api, calls } = fakeFetch(answer);
    assert.deepEqual(await api.getSignInOptions(), { redirect: expected });
    assert.deepEqual(summary(calls), [OPTIONS_GET], 'one GET, never retried');
    assert.deepEqual(bearerCalls(calls), []);
  }
  assert.equal(SIGN_IN_OPTIONS_PATH, '/operator/api/sign-in');
  assert.equal(SIGN_IN_START_PATH, '/operator/api/sign-in/start');
});

test('locked with the redirect configured: the screen offers it', async () => {
  const { api, calls } = fakeFetch(NOT_SIGNED_IN, OPTIONS_ON);
  const phase = await start(api, fakeStorage());
  assert.deepEqual(phase, lockedPhase(null, true));
  assert.deepEqual(summary(calls), [`GET ${SESSION_PATH}`, OPTIONS_GET]);
});

test('a ready console never asks for the sign-in options', async () => {
  const { api, calls } = fakeFetch(reply(200, LIVE_SESSION), reply(200, CATALOG));
  const phase = await startConsole(api, { storage: fakeStorage(), now: () => NOW, resultNotice: { tone: 'info', text: 'x' } });
  assert.equal(phase.name, 'ready');
  assert.equal(calls.length, 2);
});

test('redirect results: each callback outcome maps to a notice; unknown ones to none', () => {
  assert.equal(SIGN_IN_RESULT_PARAM, 'sign_in');
  const expected = {
    cancelled: { tone: 'info', text: SIGN_IN_MESSAGES.cancelled },
    invalid_request: { tone: 'error', text: SIGN_IN_MESSAGES.invalidRequest },
    not_signed_in: { tone: 'error', text: SIGN_IN_MESSAGES.unauthorized },
    not_an_operator: { tone: 'error', text: SIGN_IN_MESSAGES.notOperator },
    unavailable: { tone: 'error', text: SIGN_IN_MESSAGES.unavailable },
  };
  assert.deepEqual(Object.keys(expected).sort(), [...SIGN_IN_RESULTS].sort());
  for (const [value, notice] of Object.entries(expected)) {
    assert.deepEqual(signInResultNotice(`?sign_in=${value}`), notice, value);
    assert.deepEqual(signInResultNotice(`?a=1&sign_in=${value}`), notice, value);
  }
  for (const search of ['', '?', '?sign_in=', '?sign_in=ok', '?sign_in=__proto__', '?sign_in=toString', '?other=cancelled', undefined]) {
    assert.equal(signInResultNotice(search), null, String(search));
  }
});

test('a redirect result is shown on the sign-in screen, but never over its own notice', async () => {
  const result = signInResultNotice('?sign_in=not_an_operator');
  let { api } = fakeFetch(NOT_SIGNED_IN, OPTIONS_ON);
  let phase = await startConsole(api, { storage: fakeStorage(), now: () => NOW, resultNotice: result });
  assert.deepEqual(phase, lockedPhase(result, true));

  ({ api } = fakeFetch(NOT_SIGNED_IN, OPTIONS_ON));
  const expired = fakeStorage({ [ZID_SESSION_KEY]: zidSession({ expiresAt: NOW - 1 }) });
  phase = await startConsole(api, { storage: expired, now: () => NOW, resultNotice: result });
  assert.deepEqual(phase.notice, { tone: 'warning', text: SIGN_IN_MESSAGES.expired });
});

test('the redirect sign-in screen texts', () => {
  assert.equal(SIGN_IN_MESSAGES.continueWith, 'Continue with zero sign in');
  assert.equal(SIGN_IN_MESSAGES.orToken, 'Or use an access token');
});

test('the display name is exactly "zero sign in"', () => {
  assert.equal(DISPLAY_NAME, 'zero sign in');
  assert.equal(SIGN_IN_MESSAGES.footer, 'zero sign in by zero.tech');
});
