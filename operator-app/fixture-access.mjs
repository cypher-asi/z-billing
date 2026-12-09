// Fixture access for the loopback operator console.
//
// Two independent, local-only checks, re-run on every call:
//   1. Identity: a 5-minute Ed25519 (node:crypto) fixture credential for
//      'fixture-holder', preissued at construction with issuer/audience
//      labelled local-fixture-only. Signature, issuer, audience, expiry and
//      holder are re-verified on every assess(). This is not zauth/zid and
//      proves no real identity.
//   2. Grant: a separate frozen allowlist of the runnable workflow ids,
//      held for 'fixture-holder' only. It is consulted only after identity
//      verifies; an identity failure drops the grant.
// Nothing here reads inbound credentials, headers, cookies or environment
// variables. The only inputs are the two constructor booleans.

import { generateKeyPairSync, randomUUID, sign, verify } from 'node:crypto';
import { pathToFileURL } from 'node:url';

export const FIXTURE_HOLDER = 'fixture-holder';
export const FIXTURE_ISSUER = 'local-fixture-only:issuer';
export const FIXTURE_AUDIENCE = 'local-fixture-only:operator-console';
export const CREDENTIAL_LIFETIME_MS = 5 * 60 * 1000;

export const RUNNABLE_ACTION_IDS = Object.freeze([
  'account',
  'balance',
  'transactions',
  'usage-quote',
  'billing-reports',
  'zos-identity',
  'credits-grant',
  'credit-funding',
  'credit-rewards',
  'usage-metering',
  'native-subscription',
  'zos-subscription',
  'compat-credit-wallet',
  'payment-methods',
  'autobuy-plans',
  'autobuy-scheduler',
  'order-records',
]);

const DENIED = Object.freeze({ identityVerified: false, operatorAuthorized: false });

// Issue a signed credential. Module-private: callers of createFixtureAccess
// cannot supply claims or credentials. `claims` overrides exist for the
// in-file negative tests only.
function issueCredential(privateKey, now, claims = {}) {
  const payload = JSON.stringify({
    iss: FIXTURE_ISSUER,
    aud: FIXTURE_AUDIENCE,
    sub: FIXTURE_HOLDER,
    iat: now,
    exp: now + CREDENTIAL_LIFETIME_MS,
    jti: randomUUID(),
    ...claims,
  });
  const signature = sign(null, Buffer.from(payload, 'utf8'), privateKey);
  return Object.freeze({ payload, signature: Buffer.from(signature) });
}

// Returns the verified holder, or null. Every check fails closed.
function verifyCredential(credential, publicKey, now) {
  if (!credential || typeof credential.payload !== 'string' || !Buffer.isBuffer(credential.signature)) {
    return null;
  }
  let signatureOk = false;
  try {
    signatureOk = verify(null, Buffer.from(credential.payload, 'utf8'), publicKey, credential.signature);
  } catch {
    return null;
  }
  if (!signatureOk) return null;
  let claims;
  try {
    claims = JSON.parse(credential.payload);
  } catch {
    return null;
  }
  if (claims === null || typeof claims !== 'object') return null;
  if (claims.iss !== FIXTURE_ISSUER || claims.aud !== FIXTURE_AUDIENCE) return null;
  if (claims.sub !== FIXTURE_HOLDER) return null;
  if (!Number.isFinite(claims.iat) || !Number.isFinite(claims.exp)) return null;
  if (claims.exp - claims.iat > CREDENTIAL_LIFETIME_MS) return null;
  if (!(now >= claims.iat && now < claims.exp)) return null;
  return claims.sub;
}

// Internal factory. `clock` and `claims` are test seams reachable only from
// this module; the exported factory fixes them.
function buildAccess({ identityVerified = false, operatorAuthorized = false, clock = Date.now, claims, tamper } = {}) {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  // The private key is used once here and is not retained.
  let credential = identityVerified === true ? issueCredential(privateKey, clock(), claims) : null;
  if (credential && typeof tamper === 'function') credential = tamper(credential);
  const grant = operatorAuthorized === true
    ? Object.freeze({ holder: FIXTURE_HOLDER, actions: RUNNABLE_ACTION_IDS })
    : null;

  function identity() {
    return credential ? verifyCredential(credential, publicKey, clock()) : null;
  }

  function granted(holder) {
    return grant !== null && grant.holder === holder;
  }

  /** Session-level check (no action): identity, then a grant for that holder. */
  function assessSession() {
    const holder = identity();
    if (holder === null) return DENIED;
    return Object.freeze({ identityVerified: true, operatorAuthorized: granted(holder) });
  }

  /** Per-action check: identity, then the grant's frozen allowlist. */
  function assess(actionId) {
    const holder = identity();
    if (holder === null) return DENIED;
    const allowed = granted(holder)
      && typeof actionId === 'string'
      && grant.actions.includes(actionId);
    return Object.freeze({ identityVerified: true, operatorAuthorized: allowed });
  }

  return Object.freeze({ assess, assessSession });
}

export function createFixtureAccess({ identityVerified = false, operatorAuthorized = false } = {}) {
  return buildAccess({ identityVerified, operatorAuthorized });
}

// ---------------------------------------------------------------------------
// Tests: registered only for `node --test fixture-access.mjs`.
// ---------------------------------------------------------------------------

const isMain = process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href;
if (isMain && process.env.NODE_TEST_CONTEXT) {
  const { test } = await import('node:test');
  const assert = (await import('node:assert/strict')).default;
  const both = { identityVerified: true, operatorAuthorized: true };
  const deny = { identityVerified: false, operatorAuthorized: false };

  test('verified identity and grant allow every runnable action', () => {
    const access = createFixtureAccess(both);
    for (const id of RUNNABLE_ACTION_IDS) assert.deepEqual(access.assess(id), both, id);
    assert.deepEqual(access.assessSession(), both);
    assert.ok(Object.isFrozen(RUNNABLE_ACTION_IDS));
    assert.equal(RUNNABLE_ACTION_IDS.length, 17);
  });

  test('defaults deny everything', () => {
    const access = createFixtureAccess();
    assert.deepEqual(access.assess('balance'), deny);
    assert.deepEqual(access.assessSession(), deny);
  });

  test('identity without grant is not authorized', () => {
    const access = createFixtureAccess({ identityVerified: true });
    assert.deepEqual(access.assess('balance'), { identityVerified: true, operatorAuthorized: false });
    assert.deepEqual(access.assessSession(), { identityVerified: true, operatorAuthorized: false });
  });

  test('grant without identity is dropped', () => {
    const access = createFixtureAccess({ operatorAuthorized: true });
    assert.deepEqual(access.assess('balance'), deny);
    assert.deepEqual(access.assessSession(), deny);
  });

  test('unknown, protocol, blocked and non-string actions fail closed', () => {
    const access = createFixtureAccess(both);
    for (const id of ['nope', 'service-health', 'account-lifecycle', 'live-billing-hold', '', undefined, null, 1, ['balance']]) {
      assert.deepEqual(access.assess(id), { identityVerified: true, operatorAuthorized: false }, String(id));
    }
  });

  test('forged signature fails closed', () => {
    const other = generateKeyPairSync('ed25519').privateKey;
    const access = buildAccess({ ...both, tamper: (c) => issueCredential(other, Date.now()) });
    assert.deepEqual(access.assess('balance'), deny);
    assert.deepEqual(access.assessSession(), deny);
  });

  test('payload altered after signing fails closed', () => {
    const access = buildAccess({
      ...both,
      tamper: (c) => ({ payload: c.payload.replace('"sub":"fixture-holder"', '"sub":"fixture-holder" '), signature: c.signature }),
    });
    assert.deepEqual(access.assess('balance'), deny);
    const flipped = buildAccess({
      ...both,
      tamper: (c) => {
        const signature = Buffer.from(c.signature);
        signature[0] ^= 1;
        return { payload: c.payload, signature };
      },
    });
    assert.deepEqual(flipped.assess('balance'), deny);
  });

  test('expired credential fails closed and drops the grant', () => {
    let now = 1_700_000_000_000;
    const access = buildAccess({ ...both, clock: () => now });
    assert.deepEqual(access.assess('balance'), both);
    now += CREDENTIAL_LIFETIME_MS - 1;
    assert.deepEqual(access.assess('balance'), both);
    now += 1;
    assert.deepEqual(access.assess('balance'), deny);
    assert.deepEqual(access.assessSession(), deny);
  });

  test('not-yet-valid and over-long credentials fail closed', () => {
    const now = 1_700_000_000_000;
    const future = buildAccess({ ...both, clock: () => now, claims: { iat: now + 1000, exp: now + 2000 } });
    assert.deepEqual(future.assess('balance'), deny);
    const long = buildAccess({ ...both, clock: () => now, claims: { exp: now + CREDENTIAL_LIFETIME_MS + 1 } });
    assert.deepEqual(long.assess('balance'), deny);
  });

  test('wrong audience, issuer or holder fails closed', () => {
    for (const claims of [
      { aud: 'zpay-production' },
      { iss: 'https://zauth.example' },
      { sub: 'someone-else' },
      { sub: undefined },
    ]) {
      const access = buildAccess({ ...both, claims });
      assert.deepEqual(access.assess('balance'), deny, JSON.stringify(claims));
      assert.deepEqual(access.assessSession(), deny, JSON.stringify(claims));
    }
  });

  test('constructor ignores anything but the two booleans', () => {
    const access = createFixtureAccess({ identityVerified: 'yes', operatorAuthorized: 1, credential: 'x', grant: ['balance'] });
    assert.deepEqual(access.assess('balance'), deny);
    assert.ok(Object.isFrozen(access));
  });
}
