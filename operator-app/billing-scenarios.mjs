// Billing workflow scenarios for the loopback operator console.
//
// Each call runs one fixed scenario against a fresh, disposable in-memory
// fixture and reports what it observed. Inputs are fixed here; callers choose
// only the scenario id. Nothing contacts Stripe, Lago, zOS or a database, and
// no result is evidence of provider settlement or production authorization.

import { createHmac, timingSafeEqual } from 'node:crypto';

const HOLDER = 'fixture-holder';
const OTHER = 'fixture-other';
// Local fixture signing key: it signs simulated provider events only.
const EVENT_KEY = 'local-fixture-event-key';

class ScenarioError extends Error {}
const fail = (message) => { throw new ScenarioError(message); };

function signEvent(event) {
  const body = JSON.stringify(event);
  return { body, signature: createHmac('sha256', EVENT_KEY).update(body).digest('hex') };
}

function verifiedEvent({ body, signature }) {
  const expected = Buffer.from(createHmac('sha256', EVENT_KEY).update(body).digest('hex'));
  const given = Buffer.from(String(signature));
  if (given.length !== expected.length || !timingSafeEqual(given, expected)) fail('event signature rejected');
  return JSON.parse(body);
}

/** One holder's ledger with replay protection keyed by a reference. */
function createLedger(holder = HOLDER) {
  const rows = [];
  const refs = new Set();
  const balance = () => rows.reduce((sum, row) => sum + row.cents, 0);
  return {
    holder,
    rows,
    balance,
    post(ref, cents) {
      if (refs.has(ref)) return { posted: false, balance: balance() };
      if (balance() + cents < 0) fail(`insufficient balance for ${-cents} cents`);
      refs.add(ref);
      rows.push({ ref, cents });
      return { posted: true, balance: balance() };
    },
  };
}

/** Subscription state changed only by verified events, never by issuing checkout. */
function createSubscription() {
  const state = { plan: 'free', renews: false, sessions: 0, seen: new Set() };
  return {
    state,
    issueCheckout() { state.sessions += 1; return `cs_fixture_${state.sessions}`; },
    deliver(signed) {
      const event = verifiedEvent(signed);
      if (state.seen.has(event.id)) return false;
      state.seen.add(event.id);
      if (event.holder !== HOLDER) fail('event for another holder');
      if (event.type === 'subscription.active') { state.plan = event.plan; state.renews = true; }
      if (event.type === 'subscription.cancel_at_period_end') {
        if (!state.renews) fail('no renewing subscription to cancel');
        state.renews = false;
      }
      return true;
    },
  };
}

function subscriptionScenario(product) {
  const sub = createSubscription();
  const session = sub.issueCheckout();
  const afterIssue = sub.state.plan;
  const tampered = signEvent({ id: 'evt_1', type: 'subscription.active', holder: HOLDER, plan: product });
  let tamperRejected = false;
  try { sub.deliver({ body: tampered.body.replace(product, 'enterprise'), signature: tampered.signature }); } catch { tamperRejected = true; }
  const afterTamper = sub.state.plan;
  sub.deliver(tampered);
  const replayApplied = sub.deliver(tampered);
  const active = `${sub.state.plan}, renews=${sub.state.renews}`;
  sub.deliver(signEvent({ id: 'evt_2', type: 'subscription.cancel_at_period_end', holder: HOLDER }));
  let secondCancelRejected = false;
  try { sub.deliver(signEvent({ id: 'evt_3', type: 'subscription.cancel_at_period_end', holder: HOLDER })); } catch { secondCancelRejected = true; }
  if (afterIssue !== 'free' || afterTamper !== 'free' || !tamperRejected || replayApplied || !secondCancelRejected) {
    fail('subscription fixture invariant broken');
  }
  return `${product} subscription: checkout ${session} issued, plan still ${afterIssue}; tampered event rejected; `
    + `signed event → ${active}; replay ignored; cancel at period end → ${sub.state.plan}, renews=${sub.state.renews}; `
    + 'second cancel rejected. Fixture events only, not Stripe settlement.';
}

const SCENARIOS = {
  'native-subscription': () => subscriptionScenario('pro'),
  'zos-subscription': () => subscriptionScenario('zero-pro'),

  'credit-funding': () => {
    const ledger = createLedger();
    const first = ledger.post('checkout:cs_fixture_fund', 500);
    const replay = ledger.post('checkout:cs_fixture_fund', 500);
    if (!first.posted || replay.posted || ledger.balance() !== 500) fail('funding fixture invariant broken');
    return `Credit funding: 500 cents posted once for cs_fixture_fund; replay ignored; balance=${ledger.balance()} cents, `
      + `entries=${ledger.rows.length}. Simulated settlement event, not a real payment.`;
  },

  'credit-rewards': () => {
    const ledger = createLedger();
    const results = ['signup', 'daily:2026-01-01', 'referral:fixture-friend', 'signup', 'daily:2026-01-01']
      .map((reward) => [reward, ledger.post(`reward:${reward}`, 100).posted]);
    const posted = results.filter(([, ok]) => ok).map(([r]) => r);
    if (posted.length !== 3 || ledger.balance() !== 300) fail('reward fixture invariant broken');
    return `Credit rewards: posted ${posted.join(', ')}; ${results.length - posted.length} replays ignored; `
      + `balance=${ledger.balance()} cents.`;
  },

  'usage-metering': () => {
    const ledger = createLedger();
    ledger.post('grant:fixture', 50);
    const exact = ledger.post('usage:evt-1', -50);
    const replay = ledger.post('usage:evt-1', -50);
    let insufficient = false;
    try { ledger.post('usage:evt-2', -1); } catch { insufficient = true; }
    if (!exact.posted || replay.posted || !insufficient || ledger.balance() !== 0) fail('usage fixture invariant broken');
    return `Usage metering: exact-balance debit of 50 cents posted (balance 0); replay of evt-1 ignored; `
      + `new 1-cent event denied for insufficient funds; entries=${ledger.rows.length}.`;
  },

  'compat-credit-wallet': () => {
    const wallets = new Map([[HOLDER, createLedger(HOLDER)], [OTHER, createLedger(OTHER)]]);
    wallets.get(HOLDER).post('tier:starter', 1000);
    wallets.get(OTHER).post('tier:starter', 1000);
    const spend = (holder, owner, ref, units) => {
      if (holder !== owner) fail('wallet belongs to another holder');
      return wallets.get(owner).post(ref, -units);
    };
    const own = spend(HOLDER, HOLDER, 'debit:ref-1', 250);
    const replay = spend(HOLDER, HOLDER, 'debit:ref-1', 250);
    let foreign = '';
    try { spend(HOLDER, OTHER, 'debit:ref-2', 1); } catch (error) { foreign = error.message; }
    if (!own.posted || replay.posted || !foreign || wallets.get(OTHER).balance() !== 1000) fail('wallet fixture invariant broken');
    return `Compat wallet: 250 units spent once by reference ref-1 (balance ${wallets.get(HOLDER).balance()} units); `
      + `replay returned current balance; foreign wallet denied ("${foreign}") with no ledger data disclosed.`;
  },
};

export const BILLING_SCENARIO_IDS = Object.freeze(Object.keys(SCENARIOS));

export function createBillingScenarios() {
  return Object.freeze(Object.fromEntries(Object.entries(SCENARIOS).map(([id, run]) => [id, () => run()])));
}

// Internal pieces, exported for the scenario tests only.
export const internals = Object.freeze({ createLedger, createSubscription, signEvent, ScenarioError });
