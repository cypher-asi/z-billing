// Disposable loopback fixture server for the operator console.
//
// Local review and browser tests only. It binds 127.0.0.1, holds all state in
// memory, accepts no inbound credentials and contacts nothing. It is never
// packaged for deployment; production serves only the locked shell.
//
//   node fixture-server.mjs [--fixture-operator] [--port N]
//   node --test fixture-server.mjs      # HTTP contract tests

import { Server, request as httpRequest } from 'node:http';
import { readFile, realpath } from 'node:fs/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { createFixtureAccess, FIXTURE_HOLDER } from './fixture-access.mjs';
import { createBillingScenarios } from './billing-scenarios.mjs';
import { createOperationsScenarios } from './operations-scenarios.mjs';

const LOOPBACK = '127.0.0.1';
const here = (path) => fileURLToPath(new URL(path, import.meta.url));
const catalog = JSON.parse(await readFile(here('workflows.json'), 'utf8'));
const KINDS = new Map(catalog.map((w) => [w.id, w.kind]));

const API_HEADERS = {
  'Cache-Control': 'no-store',
  'X-Content-Type-Options': 'nosniff',
  'Referrer-Policy': 'no-referrer',
};
const PAGE_HEADERS = {
  'Cache-Control': 'no-store',
  'X-Content-Type-Options': 'nosniff',
  // same-origin: the console's own POSTs must carry its real Origin.
  'Referrer-Policy': 'same-origin',
  'Content-Security-Policy': "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
};

const ASSET_TYPES = {
  js: 'text/javascript; charset=utf-8',
  css: 'text/css; charset=utf-8',
  woff2: 'font/woff2',
};

class Denial extends Error {
  constructor(code, message) { super(message); this.code = code; }
}
const deny = (code, message) => { throw new Denial(code, message); };

/** The native workflows, on one in-memory ledger for the fixture holder. */
function createNativeActions() {
  const ledger = [];
  const balance = () => ledger.reduce((sum, row) => sum + row.cents, 0);
  let grants = 0;
  return {
    reads: {
      account: () => `${FIXTURE_HOLDER}: plan=free, balance=${balance()} cents, entries=${ledger.length}.`,
      balance: () => `${FIXTURE_HOLDER}: balance=${balance()} cents.`,
      transactions: () => `${FIXTURE_HOLDER}: ${ledger.length ? ledger.map((r) => `${r.type} ${r.cents > 0 ? '+' : ''}${r.cents}`).join(', ') : 'no entries'}.`,
      'usage-quote': () => `Quote for 1,000 fixture tokens: 3 cents; balance unchanged at ${balance()} cents.`,
      'zos-identity': () => `Local fixture credential verified for ${FIXTURE_HOLDER} and a separate fixture operator grant checked for this action. Not zauth or a real zOS session.`,
    },
    writes: {
      'credits-grant': () => {
        grants += 1;
        ledger.push({ type: 'grant', cents: 500, ref: `fixture-grant-${grants}` });
        return `Granted 500 cents to ${FIXTURE_HOLDER} (fixture-grant-${grants}); balance=${balance()} cents.`;
      },
    },
  };
}

function createActions() {
  const native = createNativeActions();
  const billing = createBillingScenarios();
  const operations = createOperationsScenarios();
  const reads = { ...native.reads, 'billing-reports': operations['billing-reports'] };
  const writes = { ...native.writes };
  for (const [id, run] of Object.entries(billing)) writes[id] = run;
  for (const id of ['payment-methods', 'autobuy-plans', 'autobuy-scheduler', 'order-records']) writes[id] = operations[id];
  for (const [id, kind] of KINDS) {
    const handled = Object.hasOwn(reads, id) ? 'read' : Object.hasOwn(writes, id) ? 'write' : null;
    if ((kind === 'read' || kind === 'write') !== (handled !== null) || (handled && handled !== kind)) {
      throw new Error(`catalog kind for ${id} (${kind}) does not match its handler (${handled})`);
    }
  }
  return (id, confirm) => {
    const kind = KINDS.get(id) ?? deny(404, 'Unknown workflow');
    if (kind === 'protocol' || kind === 'blocked') deny(403, `${kind === 'blocked' ? 'Blocked' : 'Reference-only'} workflow; no action runs`);
    if (kind === 'read' && confirm !== false) deny(409, 'Reads take {"confirm":false}');
    if (kind === 'write' && confirm !== true) deny(409, 'Writes need explicit confirmation');
    return (kind === 'read' ? reads : writes)[id]();
  };
}

async function confirmation(req) {
  if (!/^application\/json(?:;\s*charset=utf-8)?$/i.test(req.headers['content-type'] ?? '')) deny(415, 'Expected application/json');
  let body = '';
  for await (const chunk of req) {
    body += chunk.toString('latin1');
    if (body.length > 256) deny(413, 'Body too large');
  }
  // Exactly one of two documents: no other keys, IDs, amounts or holders.
  const match = /^\s*\{\s*"confirm"\s*:\s*(true|false)\s*\}\s*$/.exec(body);
  if (!match) deny(400, 'Expected {"confirm":boolean}');
  return match[1] === 'true';
}

async function localFile(path) {
  const expected = here(path);
  try {
    if (await realpath(expected) === expected) return await readFile(expected);
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
  }
  deny(404, 'Not built; run node build.mjs');
}

class LoopbackServer extends Server {
  listen(port = 0, host, callback) {
    if (typeof host === 'function') { callback = host; host = undefined; }
    if (host !== undefined && host !== LOOPBACK) throw new Error('Fixture server binds 127.0.0.1 only');
    if (!Number.isInteger(port) || port < 0 || port > 65535) throw new RangeError('Invalid port');
    return super.listen(port, LOOPBACK, callback);
  }
}

export function createFixtureServer({ identityVerified = false, operatorAuthorized = false } = {}) {
  const access = createFixtureAccess({ identityVerified, operatorAuthorized });
  const act = createActions();

  return new LoopbackServer(async (req, res) => {
    const send = (code, body, type = 'application/json; charset=utf-8', headers = API_HEADERS) => {
      res.writeHead(code, { 'Content-Type': type, ...headers });
      res.end(type.startsWith('application/json') ? JSON.stringify(body) : body);
    };
    try {
      const origin = `http://${LOOPBACK}:${req.socket.localPort}`;
      if (req.headersDistinct.host?.length !== 1 || req.headers.host !== `${LOOPBACK}:${req.socket.localPort}`) deny(403, 'Unknown Host');
      if (req.method !== 'GET' && req.method !== 'POST') deny(405, 'Method not allowed');
      if (req.method === 'POST' && (req.headersDistinct.origin?.length !== 1 || req.headers.origin !== origin)) {
        deny(403, 'Origin must be exactly this fixture origin');
      }
      const path = req.url; // raw origin-form path; never decoded or normalized
      if (req.method === 'GET' && (path === '/operator' || path === '/operator/')) {
        return send(200, await localFile('dist/index.html'), 'text/html; charset=utf-8', PAGE_HEADERS);
      }
      const asset = req.method === 'GET' && /^\/operator\/assets\/([a-z][a-z0-9-]*(?:\.[a-z0-9]+)*\.(js|css|woff2))$/.exec(path);
      if (asset) {
        return send(200, await localFile(`dist/assets/${asset[1]}`), ASSET_TYPES[asset[2]], PAGE_HEADERS);
      }
      if (!path.startsWith('/operator/api/')) deny(404, 'Not found');

      const session = access.assessSession();
      if (!session.identityVerified) deny(401, 'Fixture identity not verified');
      if (!session.operatorAuthorized) deny(403, 'No fixture operator grant');
      if (req.method === 'GET' && path === '/operator/api/session') {
        return send(200, { mode: 'fixture', identityVerified: true, operatorAuthorized: true });
      }
      if (req.method === 'GET' && path === '/operator/api/workflows') return send(200, catalog);

      const route = req.method === 'POST' && /^\/operator\/api\/actions\/([a-z0-9-]{1,80})$/.exec(path);
      if (!route) deny(404, 'Not found');
      const confirm = await confirmation(req);
      const decision = access.assess(route[1]); // re-checked for this exact action
      if (!decision.identityVerified) deny(401, 'Fixture identity not verified');
      if (!decision.operatorAuthorized && KINDS.has(route[1]) && ['read', 'write'].includes(KINDS.get(route[1]))) {
        deny(403, 'No fixture operator grant for this action');
      }
      send(200, { status: 'ok', evidence: `Simulation: ${act(route[1], confirm)}` });
    } catch (error) {
      const denied = error instanceof Denial;
      if (!res.headersSent) {
        send(denied ? error.code : 500, {
          status: denied ? 'denied' : 'error',
          evidence: `Simulation: ${denied ? error.message : 'fixture error'}`,
        });
      }
    }
  });
}

const isMain = process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href;

if (isMain && !process.env.NODE_TEST_CONTEXT) {
  const { values } = parseArgs({ options: { 'fixture-operator': { type: 'boolean', default: false }, port: { type: 'string', default: '4173' } } });
  if (!/^\d{1,5}$/.test(values.port)) throw new Error('--port must be a number');
  const on = values['fixture-operator'];
  const server = createFixtureServer({ identityVerified: on, operatorAuthorized: on });
  server.listen(Number(values.port), () => {
    console.log(`Fixture only: http://${LOOPBACK}:${server.address().port}/operator`);
  });
}

if (isMain && process.env.NODE_TEST_CONTEXT) {
  const { test } = await import('node:test');
  const assert = (await import('node:assert/strict')).default;

  const start = async (options) => {
    const server = createFixtureServer(options);
    await new Promise((resolve) => server.listen(0, resolve));
    return { server, port: server.address().port };
  };
  const call = (port, method, path, { body, headers = {} } = {}) => new Promise((resolve, reject) => {
    const req = httpRequest({ host: LOOPBACK, port, method, path, headers: { Host: `${LOOPBACK}:${port}`, ...headers } }, (res) => {
      let data = '';
      res.on('data', (c) => { data += c; });
      res.on('end', () => resolve({ status: res.statusCode, headers: res.headers, body: data }));
    });
    req.on('error', reject);
    req.end(body);
  });
  const post = (port, id, confirm, headers = {}) => call(port, 'POST', `/operator/api/actions/${id}`, {
    body: JSON.stringify({ confirm }),
    headers: { 'Content-Type': 'application/json', Origin: `http://${LOOPBACK}:${port}`, ...headers },
  });
  const both = { identityVerified: true, operatorAuthorized: true };

  for (const options of [{}, { identityVerified: true }, { operatorAuthorized: true }]) {
    test(`independent gates deny ${JSON.stringify(options)}`, async () => {
      const { server, port } = await start(options);
      try {
        const expected = options.identityVerified ? 403 : 401;
        assert.equal((await call(port, 'GET', '/operator/api/session')).status, expected);
        assert.equal((await call(port, 'GET', '/operator/api/workflows')).status, expected);
        assert.equal((await post(port, 'balance', false)).status, expected);
        assert.equal((await post(port, 'credits-grant', true)).status, expected);
      } finally { server.close(); }
    });
  }

  test('Host and Origin must be exactly this fixture origin', async () => {
    const { server, port } = await start(both);
    try {
      assert.equal((await call(port, 'GET', '/operator/api/session', { headers: { Host: `localhost:${port}` } })).status, 403);
      for (const origin of [undefined, 'null', `http://localhost:${port}`, 'https://zpay.zero.tech']) {
        const headers = { 'Content-Type': 'application/json' };
        if (origin !== undefined) headers.Origin = origin;
        const res = await call(port, 'POST', '/operator/api/actions/balance', { body: '{"confirm":false}', headers });
        assert.equal(res.status, 403, String(origin));
      }
      assert.throws(() => createFixtureServer().listen(0, '0.0.0.0'), /127\.0\.0\.1 only/);
    } finally { server.close(); }
  });

  test('every catalog workflow enforces its kind and confirmation', async () => {
    const { server, port } = await start(both);
    try {
      for (const w of catalog) {
        const asRead = await post(port, w.id, false);
        const asWrite = await post(port, w.id, true);
        if (w.kind === 'read') {
          assert.equal(asRead.status, 200, w.id);
          assert.match(JSON.parse(asRead.body).evidence, /^Simulation: /, w.id);
          assert.equal(asWrite.status, 409, w.id);
        } else if (w.kind === 'write') {
          assert.equal(asRead.status, 409, `${w.id} without confirmation`);
          assert.equal(asWrite.status, 200, w.id);
        } else {
          assert.equal(asRead.status, 403, w.id);
          assert.equal(asWrite.status, 403, w.id);
        }
      }
      assert.equal((await post(port, 'no-such-workflow', false)).status, 404);
      const bad = await call(port, 'POST', '/operator/api/actions/balance', {
        body: '{"confirm":false,"holder":"fixture-other"}',
        headers: { 'Content-Type': 'application/json', Origin: `http://${LOOPBACK}:${port}` },
      });
      assert.equal(bad.status, 400);
    } finally { server.close(); }
  });

  test('a confirmed grant changes the balance readback; a quote does not', async () => {
    const { server, port } = await start(both);
    try {
      const read = async (id) => JSON.parse((await post(port, id, false)).body).evidence;
      assert.match(await read('balance'), /balance=0 cents/);
      assert.equal((await post(port, 'credits-grant', true)).status, 200);
      assert.match(await read('balance'), /balance=500 cents/);
      assert.match(await read('usage-quote'), /unchanged at 500 cents/);
      assert.match(await read('balance'), /balance=500 cents/);
      assert.match(await read('transactions'), /grant \+500/);
      const session = await call(port, 'GET', '/operator/api/session');
      assert.deepEqual(JSON.parse(session.body), { mode: 'fixture', identityVerified: true, operatorAuthorized: true });
      assert.equal(session.headers['cache-control'], 'no-store');
    } finally { server.close(); }
  });

  test('assets are served only by exact name, without traversal', async () => {
    const { server, port } = await start(both);
    try {
      for (const path of ['/operator/assets/../workflows.json', '/operator/assets/%2e%2e/fixture-server.mjs', '/operator/assets/app.js/', '/fixture-server.mjs']) {
        assert.notEqual((await call(port, 'GET', path)).status, 200, path);
      }
    } finally { server.close(); }
  });
}
