import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createOperationsScenarios, OPERATIONS_READS, OPERATIONS_WRITES, internals } from './operations-scenarios.mjs';

const { createOperationsState, OperationError } = internals;

test('fixed actions only; foreign holders are refused without state changes', () => {
  const s = createOperationsScenarios();
  assert.deepEqual(Object.keys(s).sort(), [...OPERATIONS_READS, ...OPERATIONS_WRITES].sort());
  assert.ok(Object.isFrozen(s));
  const ops = createOperationsState();
  for (const call of [
    () => ops.attachMethod('fixture-other'),
    () => ops.createPlan('fixture-other', 1),
    () => ops.recordOrder('fixture-other', 'x', 1),
  ]) assert.throws(call, OperationError);
  assert.deepEqual(ops.report(), { orders: 0, cents: 0, activePlans: 0, schedulerRuns: 0 });
});

test('payment methods attach, select and remove synthetic tokens', () => {
  const evidence = createOperationsScenarios()['payment-methods']();
  assert.match(evidence, /attached pm_fixture_1 and pm_fixture_2, selected pm_fixture_2, removed it \(default now none\); 1 method\(s\) remain; foreign holder denied=true/);
  assert.doesNotMatch(evidence, /\b\d{12,19}\b/, 'no card numbers');
});

test('plan lifecycle with rejected invalid and terminal transitions', () => {
  const ops = createOperationsState();
  const id = ops.createPlan('fixture-holder', 1);
  assert.throws(() => ops.transition('fixture-holder', id, 'resume'), OperationError);
  assert.equal(ops.state.plans.get(id).status, 'active');
  assert.throws(() => ops.createPlan('fixture-holder', 0), OperationError);
  assert.match(createOperationsScenarios()['autobuy-plans'](),
    /created → paused → active → cancelled; rejected "cannot pause a paused plan" and "cannot resume a cancelled plan"/);
});

test('scheduler runs only due active plans, once per day', () => {
  const ops = createOperationsState();
  const active = ops.createPlan('fixture-holder', 1);
  const paused = ops.createPlan('fixture-holder', 1);
  ops.transition('fixture-holder', paused, 'pause');
  assert.deepEqual(ops.runScheduler(0), [], 'not yet due');
  assert.deepEqual(ops.runScheduler(1), [active]);
  assert.deepEqual(ops.runScheduler(1), []);
  assert.deepEqual(ops.runScheduler(2), [active]);
});

test('duplicate orders persist across calls; reports are aggregate and isolated', () => {
  const s = createOperationsScenarios();
  assert.match(s['order-records'](), /recorded; duplicate rejected; 1 order\(s\)/);
  assert.match(s['order-records'](), /already recorded; duplicate rejected; 1 order\(s\)/);
  const report = s['billing-reports']();
  assert.match(report, /orders=1, order cents=1500/);
  assert.doesNotMatch(report, /fixture-holder|order-fixture/);
  assert.match(createOperationsScenarios()['billing-reports'](), /orders=0, order cents=0/, 'new instance starts clean');
});
