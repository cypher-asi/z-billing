import { test } from 'node:test';
import assert from 'node:assert/strict';
import { BILLING_SCENARIO_IDS, createBillingScenarios, internals } from './billing-scenarios.mjs';

const { createLedger, createSubscription, signEvent, ScenarioError } = internals;

test('only the six fixed scenarios exist, and each run starts fresh', () => {
  assert.deepEqual([...BILLING_SCENARIO_IDS].sort(), [
    'compat-credit-wallet', 'credit-funding', 'credit-rewards', 'native-subscription', 'usage-metering', 'zos-subscription',
  ]);
  const scenarios = createBillingScenarios();
  for (const id of BILLING_SCENARIO_IDS) assert.equal(scenarios[id](), scenarios[id](), id);
  assert.ok(Object.isFrozen(scenarios));
});

test('issuing checkout changes no plan; only an intact signed event does', () => {
  const sub = createSubscription();
  sub.issueCheckout();
  assert.equal(sub.state.plan, 'free');
  const event = signEvent({ id: 'e1', type: 'subscription.active', holder: 'fixture-holder', plan: 'pro' });
  assert.throws(() => sub.deliver({ body: event.body, signature: '0'.repeat(64) }), ScenarioError);
  assert.throws(() => sub.deliver({ body: event.body.replace('pro', 'max'), signature: event.signature }), ScenarioError);
  assert.equal(sub.state.plan, 'free');
  assert.equal(sub.deliver(event), true);
  assert.equal(sub.deliver(event), false, 'replay is ignored');
  assert.deepEqual([sub.state.plan, sub.state.renews], ['pro', true]);
});

test('cancellation needs a renewing plan and keeps the current plan', () => {
  const sub = createSubscription();
  const cancel = (id) => signEvent({ id, type: 'subscription.cancel_at_period_end', holder: 'fixture-holder' });
  assert.throws(() => sub.deliver(cancel('c0')), ScenarioError);
  sub.deliver(signEvent({ id: 'a', type: 'subscription.active', holder: 'fixture-holder', plan: 'pro' }));
  sub.deliver(cancel('c1'));
  assert.deepEqual([sub.state.plan, sub.state.renews], ['pro', false]);
  assert.throws(() => sub.deliver(signEvent({ id: 'x', type: 'subscription.active', holder: 'someone', plan: 'pro' })), ScenarioError);
});

test('ledger posts each reference once and refuses overdrafts without changing state', () => {
  const ledger = createLedger();
  assert.deepEqual(ledger.post('fund', 100), { posted: true, balance: 100 });
  assert.deepEqual(ledger.post('fund', 100), { posted: false, balance: 100 });
  assert.deepEqual(ledger.post('use', -100), { posted: true, balance: 0 });
  assert.throws(() => ledger.post('use-2', -1), ScenarioError);
  assert.equal(ledger.rows.length, 2);
});

test('scenario evidence reports observed outcomes', () => {
  const s = createBillingScenarios();
  assert.match(s['native-subscription'](), /plan still free; tampered event rejected; signed event → pro, renews=true; replay ignored/);
  assert.match(s['zos-subscription'](), /zero-pro/);
  assert.match(s['credit-funding'](), /posted once .* replay ignored; balance=500 cents, entries=1/);
  assert.match(s['credit-rewards'](), /posted signup, daily:2026-01-01, referral:fixture-friend; 2 replays ignored; balance=300 cents/);
  assert.match(s['usage-metering'](), /balance 0\); replay of evt-1 ignored; new 1-cent event denied/);
  assert.match(s['compat-credit-wallet'](), /balance 750 units\); replay returned current balance; foreign wallet denied/);
  for (const id of BILLING_SCENARIO_IDS) assert.doesNotMatch(s[id](), /fixture-other|1000/, `${id} leaks the other wallet`);
});
