// Operator console UI.
//
// Uses the vendored React UMD globals (window.React / window.ReactDOM) and
// React.createElement only: no JSX, no bundler. All requests go through
// ./api.js (relative, so the fingerprinted asset directory keeps working).
// Importable in Node: nothing touches the DOM or window until boot() finds
// React, ReactDOM and a document, so test.mjs can exercise the pure helpers.

import {
  ForbiddenError,
  InvalidCatalogError,
  RejectedError,
  RequestRefusedError,
  createOperatorApi,
  locksConsole,
} from './api.js';

export const KIND_LABELS = Object.freeze({
  read: 'Fixture readback',
  write: 'Write simulation',
  protocol: 'Protocol guide',
  blocked: 'Blocked',
});

export const MESSAGES = Object.freeze({
  loading: 'Checking fixture access and loading workflows…',
  heading: 'Workflow catalog',
  notice: 'Fixture access authorized · Not a live identity or payment session.',
  lockedHeading: 'Console locked',
  locked:
    'Sign in with zero sign in as an authorized operator, then reload this page. ' +
    'The workflow catalog and all evidence shown in this console were cleared.',
  unavailableHeading: 'Workflow catalog unavailable',
  stale: 'Stale after a write — run the readback again.',
  uncertain:
    'No verified result. Check fixture evidence before running again. The request was not retried.',
  pendingRead: 'Getting readback…',
  pendingWrite: 'Running fixture simulation…',
  denied: 'Denied by the fixture (HTTP 403). Your session is still valid. The action was not retried.',
});

const NO_ACTION = Object.freeze({
  protocol: 'Protocol guide only. There is no console action for this workflow.',
  blocked: 'Blocked. There is no console action for this workflow.',
});

/** Case-insensitive match on title, id, category and description, plus an optional kind. */
export function filterWorkflows(workflows, query, kind) {
  const needle = String(query ?? '').trim().toLowerCase();
  return workflows.filter(
    (workflow) =>
      (!kind || workflow.kind === kind) &&
      (!needle ||
        [workflow.title, workflow.id, workflow.category, workflow.description].some((field) =>
          field.toLowerCase().includes(needle),
        )),
  );
}

export function countText(shown, total) {
  return `${shown} of ${total} workflows shown.`;
}

export function resultText(result) {
  return `${result.status} — ${result.evidence}`;
}

/** Map an action error to { lock: true } or the { tone, text } shown in the card. */
export function describeFailure(error) {
  if (locksConsole(error)) {
    return { lock: true };
  }
  if (error instanceof ForbiddenError) {
    // performAction always re-checks the session on 403; an unchecked 403 fails closed.
    return error.sessionRechecked ? { tone: 'denied', text: MESSAGES.denied } : { lock: true };
  }
  if (error instanceof RejectedError) {
    return {
      tone: 'rejected',
      text: `Rejected by the fixture (HTTP ${error.status}). The request was not retried.`,
    };
  }
  if (error instanceof RequestRefusedError) {
    return { tone: 'refused', text: `${error.message} Nothing was sent.` };
  }
  return { tone: 'uncertain', text: MESSAGES.uncertain };
}

/** Text for a catalog load failure that does not lock the console. */
export function catalogFailureText(error) {
  if (error instanceof InvalidCatalogError) {
    return 'The workflow catalog failed validation, so nothing from it is shown. The request was not retried.';
  }
  if (error instanceof RejectedError) {
    return `The workflow catalog request was rejected (HTTP ${error.status}). It was not retried.`;
  }
  return 'The workflow catalog could not be loaded and the request was not retried. Reload the page to try again.';
}

// Per-workflow action state. `writeEpoch` counts successful writes; a read
// that started before the latest successful write can only show as stale.
const EMPTY_CARD = Object.freeze({
  kind: null,
  pending: false,
  confirmed: false,
  startedEpoch: 0,
  result: null,
});
const STALE_RESULT = Object.freeze({ tone: 'stale', text: MESSAGES.stale });

export const initialActions = Object.freeze({ writeEpoch: 0, cards: Object.freeze({}) });

export function getCard(state, id) {
  return Object.hasOwn(state.cards, id) ? state.cards[id] : EMPTY_CARD;
}

function withCard(state, id, card) {
  return { writeEpoch: state.writeEpoch, cards: { ...state.cards, [id]: card } };
}

export function actionsReducer(state, event) {
  const card = event.id === undefined ? EMPTY_CARD : getCard(state, event.id);
  switch (event.type) {
    case 'reset':
      return initialActions;
    case 'confirm':
      if (card.pending) {
        return state;
      }
      return withCard(state, event.id, { ...card, confirmed: event.checked === true });
    case 'start':
      // The confirmation is consumed by the attempt, whatever its outcome.
      return withCard(state, event.id, {
        ...card,
        kind: event.kind,
        pending: true,
        confirmed: false,
        startedEpoch: state.writeEpoch,
        result: {
          tone: 'pending',
          text: event.kind === 'write' ? MESSAGES.pendingWrite : MESSAGES.pendingRead,
        },
      });
    case 'success': {
      const shown = { tone: 'ok', text: resultText(event.result) };
      if (event.kind === 'write') {
        const cards = {};
        for (const [id, other] of Object.entries(state.cards)) {
          // Every read result on screen, including reads still in flight, is now stale.
          cards[id] = other.kind === 'read' && other.result ? { ...other, result: STALE_RESULT } : other;
        }
        cards[event.id] = { ...card, kind: 'write', pending: false, confirmed: false, result: shown };
        return { writeEpoch: state.writeEpoch + 1, cards };
      }
      const stale = card.startedEpoch !== state.writeEpoch;
      return withCard(state, event.id, {
        ...card,
        pending: false,
        result: stale ? STALE_RESULT : shown,
      });
    }
    case 'failure':
      return withCard(state, event.id, {
        ...card,
        pending: false,
        confirmed: false,
        result: { tone: event.tone, text: event.text },
      });
    default:
      return state;
  }
}

/** Build the root component around a React instance and an operator API client. */
export function createConsole(React, api) {
  const h = React.createElement;
  const { useCallback, useEffect, useReducer, useRef, useState } = React;

  function ResultRegion({ result }) {
    const tone = result ? result.tone : 'empty';
    const className = `result result-${tone}${tone === 'stale' ? ' stale' : ''}`;
    return h('div', { role: 'status', className }, result ? result.text : '');
  }

  function Controls({ workflow, card, onRun, onConfirm }) {
    if (workflow.kind === 'read') {
      return h(
        'div',
        { className: 'controls' },
        h(
          'button',
          { type: 'button', disabled: card.pending, onClick: () => onRun(workflow, false) },
          'Get readback',
        ),
        h(ResultRegion, { result: card.result }),
      );
    }
    if (workflow.kind === 'write') {
      return h(
        'div',
        { className: 'controls' },
        h(
          'label',
          { className: 'confirm' },
          h('input', {
            type: 'checkbox',
            checked: card.confirmed,
            disabled: card.pending,
            onChange: (event) => onConfirm(workflow.id, event.target.checked),
          }),
          `Confirm fixture simulation: ${workflow.title}`,
        ),
        h(
          'button',
          {
            type: 'button',
            disabled: card.pending || !card.confirmed,
            onClick: () => onRun(workflow, card.confirmed === true),
          },
          'Run simulation',
        ),
        h(ResultRegion, { result: card.result }),
      );
    }
    // Protocol guides and blocked workflows: text only, nothing focusable.
    return h('p', { className: 'no-action' }, NO_ACTION[workflow.kind]);
  }

  function WorkflowCard({ workflow, card, onRun, onConfirm }) {
    const titleId = `title-${workflow.id}`;
    return h(
      'article',
      { className: `workflow workflow-${workflow.kind}`, 'aria-labelledby': titleId },
      h('h2', { id: titleId }, workflow.title),
      h(
        'p',
        { className: 'meta' },
        h('span', { className: `tag tag-${workflow.kind}` }, KIND_LABELS[workflow.kind]),
        h('span', null, workflow.category),
        h('code', null, workflow.id),
      ),
      h('p', null, workflow.description),
      h('p', null, `Evidence: ${workflow.evidence}`),
      workflow.routes.length > 0
        ? h(
            'div',
            { className: 'routes' },
            'Routes',
            h(
              'ul',
              null,
              workflow.routes.map((route, index) => h('li', { key: index }, h('code', null, route))),
            ),
          )
        : null,
      h(Controls, { workflow, card, onRun, onConfirm }),
    );
  }

  function Catalog({ workflows, actions, onRun, onConfirm }) {
    const [query, setQuery] = useState('');
    const [kind, setKind] = useState('');
    const shown = filterWorkflows(workflows, query, kind);
    return h(
      'main',
      null,
      h('h1', null, MESSAGES.heading),
      h('p', { className: 'notice' }, MESSAGES.notice),
      h(
        'div',
        { className: 'filters' },
        h(
          'div',
          { className: 'field' },
          h('label', { htmlFor: 'workflow-search' }, 'Find a workflow'),
          h('input', {
            id: 'workflow-search',
            type: 'search',
            placeholder: 'Title, category or ID',
            autoComplete: 'off',
            spellCheck: false,
            value: query,
            onChange: (event) => setQuery(event.target.value),
          }),
        ),
        h(
          'div',
          { className: 'field' },
          h('label', { htmlFor: 'workflow-kind' }, 'Workflow type'),
          h(
            'select',
            { id: 'workflow-kind', value: kind, onChange: (event) => setKind(event.target.value) },
            h('option', { value: '' }, 'All types'),
            Object.entries(KIND_LABELS).map(([value, label]) => h('option', { key: value, value }, label)),
          ),
        ),
      ),
      h('p', { role: 'status', className: 'count' }, countText(shown.length, workflows.length)),
      h(
        'div',
        { className: 'workflows' },
        shown.map((workflow) =>
          h(WorkflowCard, {
            key: workflow.id,
            workflow,
            card: getCard(actions, workflow.id),
            onRun,
            onConfirm,
          }),
        ),
      ),
    );
  }

  function App() {
    const [phase, setPhase] = useState({ name: 'loading' });
    const [workflows, setWorkflows] = useState([]);
    const [actions, dispatch] = useReducer(actionsReducer, initialActions);
    // Bumped on lock: completions from an older generation are discarded.
    const generation = useRef(0);
    const inFlight = useRef(new Set());
    const started = useRef(false);

    const lock = useCallback(() => {
      generation.current += 1;
      inFlight.current = new Set();
      setWorkflows([]);
      dispatch({ type: 'reset' });
      setPhase({ name: 'locked' });
    }, []);

    useEffect(() => {
      if (started.current) {
        return;
      }
      started.current = true;
      const gen = generation.current;
      api.openConsole().then(
        (opened) => {
          if (gen !== generation.current) return;
          setWorkflows(opened.workflows);
          setPhase({ name: 'ready' });
        },
        (error) => {
          if (gen !== generation.current) return;
          if (locksConsole(error)) {
            lock();
            return;
          }
          setPhase({ name: 'unavailable', text: catalogFailureText(error) });
        },
      );
    }, [lock]);

    // One explicit click, at most one request; never retried.
    const onRun = useCallback(
      (workflow, confirm) => {
        if (inFlight.current.has(workflow.id)) {
          return;
        }
        const gen = generation.current;
        const pending = inFlight.current;
        pending.add(workflow.id);
        dispatch({ type: 'start', id: workflow.id, kind: workflow.kind });
        api.performAction(workflow, { confirm: confirm === true }).then(
          (result) => {
            if (gen !== generation.current) return;
            pending.delete(workflow.id);
            dispatch({ type: 'success', id: workflow.id, kind: workflow.kind, result });
          },
          (error) => {
            if (gen !== generation.current) return;
            pending.delete(workflow.id);
            const failure = describeFailure(error);
            if (failure.lock) {
              lock();
              return;
            }
            dispatch({ type: 'failure', id: workflow.id, tone: failure.tone, text: failure.text });
          },
        );
      },
      [lock],
    );

    const onConfirm = useCallback((id, checked) => {
      dispatch({ type: 'confirm', id, checked });
    }, []);

    if (phase.name === 'locked') {
      return h(
        'main',
        null,
        h(
          'section',
          { className: 'panel locked', 'aria-labelledby': 'locked-title' },
          h('h1', { id: 'locked-title' }, MESSAGES.lockedHeading),
          h('p', null, MESSAGES.locked),
        ),
      );
    }
    if (phase.name === 'unavailable') {
      return h(
        'main',
        null,
        h(
          'section',
          { className: 'panel', 'aria-labelledby': 'unavailable-title' },
          h('h1', { id: 'unavailable-title' }, MESSAGES.unavailableHeading),
          h('p', { role: 'alert' }, phase.text),
        ),
      );
    }
    if (phase.name === 'loading') {
      return h('main', null, h('p', { role: 'status', className: 'panel' }, MESSAGES.loading));
    }
    return h(Catalog, { workflows, actions, onRun, onConfirm });
  }

  return App;
}

function boot() {
  const { React, ReactDOM, document } = globalThis;
  if (typeof document === 'undefined' || document === null) {
    return;
  }
  const container = document.getElementById('root');
  if (!container) {
    return;
  }
  if (!React || !ReactDOM || typeof ReactDOM.createRoot !== 'function') {
    container.textContent = 'The operator console could not start: React did not load. Nothing was requested.';
    return;
  }
  const api = createOperatorApi((path, init) => globalThis.fetch(path, init));
  ReactDOM.createRoot(container).render(React.createElement(createConsole(React, api)));
}

boot();
