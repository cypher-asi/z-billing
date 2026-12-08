// Service and legacy operations for the loopback operator console.
//
// One instance keeps its in-memory state, so scheduler replays and duplicate
// orders are visible across calls; a new instance starts clean. Every action
// is fixed and scoped to the synthetic holder. No card data, provider call,
// scheduler process or database is involved.

const HOLDER = 'fixture-holder';

class OperationError extends Error {}
const fail = (message) => { throw new OperationError(message); };

const PLAN_TRANSITIONS = Object.freeze({
  pause: ['active'],
  resume: ['paused'],
  cancel: ['active', 'paused'],
});
const AFTER = Object.freeze({ pause: 'paused', resume: 'active', cancel: 'cancelled' });

function createOperationsState() {
  const state = {
    methods: [],
    defaultMethod: null,
    plans: new Map(),
    history: [],
    runs: new Set(),
    orders: new Map(),
    nextMethod: 1,
    nextPlan: 1,
  };

  function scoped(holder) {
    if (holder !== HOLDER) fail('outside the fixture holder');
  }

  return {
    state,
    attachMethod(holder) {
      scoped(holder);
      // A synthetic processor token stands in for a card; no card data exists here.
      const id = `pm_fixture_${state.nextMethod++}`;
      state.methods.push({ id, holder });
      return id;
    },
    selectMethod(holder, id) {
      scoped(holder);
      if (!state.methods.some((m) => m.id === id)) fail('unknown payment method');
      state.defaultMethod = id;
    },
    removeMethod(holder, id) {
      scoped(holder);
      const before = state.methods.length;
      state.methods = state.methods.filter((m) => m.id !== id);
      if (state.methods.length === before) fail('unknown payment method');
      if (state.defaultMethod === id) state.defaultMethod = null;
    },
    createPlan(holder, packsPerPeriod) {
      scoped(holder);
      if (!Number.isInteger(packsPerPeriod) || packsPerPeriod < 1) fail('invalid packs per period');
      const id = `plan_fixture_${state.nextPlan++}`;
      state.plans.set(id, { id, holder, status: 'active', packsPerPeriod, nextRunDay: 1 });
      state.history.push([id, 'created']);
      return id;
    },
    transition(holder, id, action) {
      scoped(holder);
      const plan = state.plans.get(id) ?? fail('unknown plan');
      if (!PLAN_TRANSITIONS[action]?.includes(plan.status)) fail(`cannot ${action} a ${plan.status} plan`);
      plan.status = AFTER[action];
      state.history.push([id, AFTER[action]]);
    },
    runScheduler(day) {
      const ran = [];
      for (const plan of state.plans.values()) {
        const key = `${plan.id}@${day}`;
        if (plan.status !== 'active' || plan.nextRunDay > day || state.runs.has(key)) continue;
        state.runs.add(key);
        ran.push(plan.id);
      }
      return ran;
    },
    recordOrder(holder, reference, cents) {
      scoped(holder);
      if (state.orders.has(reference)) return false;
      state.orders.set(reference, { holder, cents, outcome: 'recorded' });
      return true;
    },
    report() {
      const orders = [...state.orders.values()];
      return {
        orders: orders.length,
        cents: orders.reduce((sum, o) => sum + o.cents, 0),
        activePlans: [...state.plans.values()].filter((p) => p.status === 'active').length,
        schedulerRuns: state.runs.size,
      };
    },
  };
}

export function createOperationsScenarios() {
  const ops = createOperationsState();

  const scenarios = {
    'payment-methods': () => {
      const a = ops.attachMethod(HOLDER);
      const b = ops.attachMethod(HOLDER);
      ops.selectMethod(HOLDER, b);
      ops.removeMethod(HOLDER, b);
      let foreign = false;
      try { ops.attachMethod('fixture-other'); } catch { foreign = true; }
      return `Payment methods: attached ${a} and ${b}, selected ${b}, removed it (default now ${ops.state.defaultMethod ?? 'none'}); `
        + `${ops.state.methods.length} method(s) remain; foreign holder denied=${foreign}. Synthetic tokens, no card data.`;
    },
    'autobuy-plans': () => {
      const id = ops.createPlan(HOLDER, 2);
      ops.transition(HOLDER, id, 'pause');
      let invalid = '';
      try { ops.transition(HOLDER, id, 'pause'); } catch (error) { invalid = error.message; }
      ops.transition(HOLDER, id, 'resume');
      ops.transition(HOLDER, id, 'cancel');
      let terminal = '';
      try { ops.transition(HOLDER, id, 'resume'); } catch (error) { terminal = error.message; }
      const history = ops.state.history.filter(([plan]) => plan === id).map(([, step]) => step).join(' → ');
      return `Autobuy plan ${id}: ${history}; rejected "${invalid}" and "${terminal}" without changing state.`;
    },
    'autobuy-scheduler': () => {
      const id = ops.createPlan(HOLDER, 1);
      const first = ops.runScheduler(1);
      const replay = ops.runScheduler(1);
      return `Scheduler day 1: ran ${first.length} due active plan(s) (${first.join(', ') || 'none'}); replay ran ${replay.length}; `
        + `plan ${id} recorded once. No scheduler process started.`;
    },
    'order-records': () => {
      const first = ops.recordOrder(HOLDER, 'order-fixture-1', 1500);
      const duplicate = ops.recordOrder(HOLDER, 'order-fixture-1', 1500);
      return `Order order-fixture-1: ${first ? 'recorded' : 'already recorded'}; duplicate ${duplicate ? 'accepted' : 'rejected'}; `
        + `${ops.state.orders.size} order(s) on record. Outcome record only, no fulfillment.`;
    },
    'billing-reports': () => {
      const r = ops.report();
      return `Aggregate report: orders=${r.orders}, order cents=${r.cents}, active plans=${r.activePlans}, `
        + `scheduler runs=${r.schedulerRuns}. Aggregates only; no holder identifiers.`;
    },
  };
  return Object.freeze(scenarios);
}

export const OPERATIONS_READS = Object.freeze(['billing-reports']);
export const OPERATIONS_WRITES = Object.freeze(['payment-methods', 'autobuy-plans', 'autobuy-scheduler', 'order-records']);
export const internals = Object.freeze({ createOperationsState, OperationError });
