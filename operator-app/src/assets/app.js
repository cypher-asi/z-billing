// Operator console UI.
//
// Uses the vendored React UMD globals (window.React / window.ReactDOM) and
// React.createElement only: no JSX, no bundler. All requests go through
// ./api.js (relative, so the fingerprinted asset directory keeps working).
// Importable in Node: nothing touches the DOM or window until boot() finds
// React, ReactDOM and a document, so test.mjs can exercise the pure helpers.
//
// The session's mode ('live' or 'fixture', checked by api.js) picks the labels
// and messages: labelsFor(mode) and messagesFor(mode). Fixture strings are the
// defaults, so helpers called without a mode keep their fixture wording.

import {
  ForbiddenError,
  InvalidCatalogError,
  RejectedError,
  RequestRefusedError,
  SessionRejectedError,
  UnauthorizedError,
  createOperatorApi,
  locksConsole,
  verifiedStripeUrl,
} from './api.js';

export const KIND_LABELS = Object.freeze({
  read: 'Fixture readback',
  write: 'Write simulation',
  protocol: 'Protocol guide',
  blocked: 'Blocked',
});

export const LIVE_KIND_LABELS = Object.freeze({
  ...KIND_LABELS,
  read: 'Live readback',
  write: 'Live action',
});

export const MESSAGES = Object.freeze({
  // Shown before the session (and so the mode) is known: mode-neutral.
  loading: 'Checking operator access and loading workflows…',
  heading: 'Workflow catalog',
  modeBanner: 'Mode: FIXTURE',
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
  runWrite: 'Run simulation',
  denied: 'Denied by the fixture (HTTP 403). Your session is still valid. The action was not retried.',
  signOut: 'Sign out',
  hostedPageNote: 'A hosted page is not proof of payment; run the readbacks after Stripe confirms.',
});

export const LIVE_MESSAGES = Object.freeze({
  ...MESSAGES,
  modeBanner: 'Mode: LIVE',
  notice:
    'LIVE MODE · zero sign in operator · Actions use live Stripe and write production billing data. Real money moves.',
  uncertain:
    'No verified result. Check Stripe and the billing readbacks before running again. The request was not retried.',
  pendingWrite: 'Running live action…',
  runWrite: 'Run live action',
  denied: 'Denied by the server (HTTP 403). Your session is still valid. The action was not retried.',
});

export const SIGN_IN_MESSAGES = Object.freeze({
  label: 'zero sign in access token',
  button: 'Sign in',
  unauthorized: 'zero sign in did not accept this token (expired, revoked or for another audience).',
  notOperator: 'Signed in, but this identity is not an authorized operator.',
  unavailable: 'zero sign in could not be checked right now. Try again later.',
  refused: 'That does not look like an access token. Nothing was sent.',
  failed: 'Sign in could not be completed. The request was not retried.',
});

const NO_ACTION = Object.freeze({
  protocol: 'Protocol guide only. There is no console action for this workflow.',
  blocked: 'Blocked. There is no console action for this workflow.',
});

function isLive(mode) {
  return mode === 'live';
}

/** Kind labels for a session mode; anything but 'live' gets the fixture labels. */
export function labelsFor(mode) {
  return isLive(mode) ? LIVE_KIND_LABELS : KIND_LABELS;
}

/** Messages for a session mode; anything but 'live' gets the fixture messages. */
export function messagesFor(mode) {
  return isLive(mode) ? LIVE_MESSAGES : MESSAGES;
}

/** Text of the write confirmation checkbox. */
export function confirmLabel(mode, title) {
  return isLive(mode)
    ? `Confirm live action (real Stripe, production data): ${title}`
    : `Confirm fixture simulation: ${title}`;
}

/** Append the server's plain-text message, when the error carries one. */
export function withServerMessage(text, error) {
  const message = error?.serverMessage;
  return typeof message === 'string' && message.length > 0 ? `${text} Server message: ${message}` : text;
}

/**
 * { href, host, text } for a Stripe-hosted page link, or null. The url is
 * re-checked with api.js's allowlist, so only a validated URL is ever rendered.
 */
export function stripeLink(url) {
  const href = verifiedStripeUrl(url);
  if (href === null) {
    return null;
  }
  const { host } = new URL(href);
  return Object.freeze({ href, host, text: `Continue at Stripe (${host})` });
}

/** Short text for a failed sign-in. */
export function signInFailureText(error) {
  let text = SIGN_IN_MESSAGES.failed;
  if (error instanceof RequestRefusedError) {
    return SIGN_IN_MESSAGES.refused;
  }
  if (error instanceof UnauthorizedError) {
    text = SIGN_IN_MESSAGES.unauthorized;
  } else if (error instanceof SessionRejectedError && error.status === 403) {
    text = SIGN_IN_MESSAGES.notOperator;
  } else if (error?.status === 503) {
    text = SIGN_IN_MESSAGES.unavailable;
  }
  return withServerMessage(text, error);
}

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
export function describeFailure(error, mode = 'fixture') {
  const messages = messagesFor(mode);
  if (locksConsole(error)) {
    return { lock: true };
  }
  if (error instanceof ForbiddenError) {
    // performAction always re-checks the session on 403; an unchecked 403 fails closed.
    return error.sessionRechecked ? { tone: 'denied', text: messages.denied } : { lock: true };
  }
  if (error instanceof RejectedError) {
    const who = isLive(mode) ? 'the server' : 'the fixture';
    return {
      tone: 'rejected',
      text: withServerMessage(`Rejected by ${who} (HTTP ${error.status}). The request was not retried.`, error),
    };
  }
  if (error instanceof RequestRefusedError) {
    return { tone: 'refused', text: `${error.message} Nothing was sent.` };
  }
  return { tone: 'uncertain', text: withServerMessage(messages.uncertain, error) };
}

/** Text for a catalog load failure that does not lock the console. */
export function catalogFailureText(error) {
  if (error instanceof InvalidCatalogError) {
    return 'The workflow catalog failed validation, so nothing from it is shown. The request was not retried.';
  }
  if (error instanceof RejectedError) {
    return withServerMessage(
      `The workflow catalog request was rejected (HTTP ${error.status}). It was not retried.`,
      error,
    );
  }
  return withServerMessage(
    'The workflow catalog could not be loaded and the request was not retried. Reload the page to try again.',
    error,
  );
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
          text: event.kind === 'write' ? messagesFor(event.mode).pendingWrite : messagesFor(event.mode).pendingRead,
        },
      });
    case 'success': {
      const shown = { tone: 'ok', text: resultText(event.result) };
      // Only a url that api.js verified as a Stripe-hosted page is kept.
      const link = stripeLink(event.result.url);
      if (link !== null) {
        shown.url = link.href;
      }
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
    const status = h('div', { role: 'status', className }, result ? result.text : '');
    const link = result && result.tone === 'ok' ? stripeLink(result.url) : null;
    if (link === null) {
      return status;
    }
    return h(
      React.Fragment,
      null,
      status,
      h(
        'p',
        { className: 'result-link' },
        h('a', { href: link.href, rel: 'noopener noreferrer', target: '_blank' }, link.text),
      ),
      h('p', { className: 'result-note' }, MESSAGES.hostedPageNote),
    );
  }

  function Controls({ workflow, card, mode, onRun, onConfirm }) {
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
          confirmLabel(mode, workflow.title),
        ),
        h(
          'button',
          {
            type: 'button',
            disabled: card.pending || !card.confirmed,
            onClick: () => onRun(workflow, card.confirmed === true),
          },
          messagesFor(mode).runWrite,
        ),
        h(ResultRegion, { result: card.result }),
      );
    }
    // Protocol guides and blocked workflows: text only, nothing focusable.
    return h('p', { className: 'no-action' }, NO_ACTION[workflow.kind]);
  }

  function WorkflowCard({ workflow, card, mode, onRun, onConfirm }) {
    const titleId = `title-${workflow.id}`;
    return h(
      'article',
      { className: `workflow workflow-${workflow.kind}`, 'aria-labelledby': titleId },
      h('h2', { id: titleId }, workflow.title),
      h(
        'p',
        { className: 'meta' },
        h('span', { className: `tag tag-${workflow.kind}` }, labelsFor(mode)[workflow.kind]),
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
      h(Controls, { workflow, card, mode, onRun, onConfirm }),
    );
  }

  function Catalog({ workflows, actions, mode, signingOut, onRun, onConfirm, onSignOut }) {
    const [query, setQuery] = useState('');
    const [kind, setKind] = useState('');
    const shown = filterWorkflows(workflows, query, kind);
    const messages = messagesFor(mode);
    const live = isLive(mode);
    return h(
      'main',
      null,
      h('p', { className: `mode-banner mode-${live ? 'live' : 'fixture'}`, role: 'status' }, messages.modeBanner),
      h(
        'div',
        { className: 'catalog-head' },
        h('h1', null, messages.heading),
        h('button', { type: 'button', className: 'sign-out', disabled: signingOut, onClick: onSignOut }, messages.signOut),
      ),
      h('p', { className: `notice${live ? ' notice-live' : ''}` }, messages.notice),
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
            Object.entries(labelsFor(mode)).map(([value, label]) => h('option', { key: value, value }, label)),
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
            mode,
            onRun,
            onConfirm,
          }),
        ),
      ),
    );
  }

  // Locked page sign-in: the token is read from an uncontrolled field, which is
  // cleared at once; it is never held in React state or stored anywhere.
  function SignInForm({ onSignedIn }) {
    const field = useRef(null);
    const busy = useRef(false);
    const [pending, setPending] = useState(false);
    const [failure, setFailure] = useState('');

    // CSP form-action 'none': the native submission is always prevented.
    const onSubmit = (event) => {
      event.preventDefault();
      if (busy.current) {
        return;
      }
      const input = field.current;
      const token = input ? input.value : '';
      if (input) {
        input.value = '';
      }
      busy.current = true;
      setPending(true);
      setFailure('');
      api.signIn(token).then(
        () => {
          busy.current = false;
          onSignedIn();
        },
        (error) => {
          busy.current = false;
          setPending(false);
          setFailure(signInFailureText(error));
        },
      );
    };

    return h(
      'form',
      { className: 'sign-in', onSubmit, noValidate: true },
      h(
        'div',
        { className: 'field' },
        h('label', { htmlFor: 'access-token' }, SIGN_IN_MESSAGES.label),
        h('input', {
          id: 'access-token',
          ref: field,
          type: 'password',
          autoComplete: 'off',
          autoCapitalize: 'none',
          spellCheck: false,
          disabled: pending,
        }),
      ),
      h('button', { type: 'submit', disabled: pending }, SIGN_IN_MESSAGES.button),
      h('p', { role: 'alert', className: 'sign-in-error' }, failure),
    );
  }

  function App() {
    const [phase, setPhase] = useState({ name: 'loading' });
    const [workflows, setWorkflows] = useState([]);
    const [actions, dispatch] = useReducer(actionsReducer, initialActions);
    const [signingOut, setSigningOut] = useState(false);
    // Bumped on lock and on every (re)open: completions from an older generation are discarded.
    const generation = useRef(0);
    const inFlight = useRef(new Set());
    const started = useRef(false);
    const mode = phase.name === 'ready' ? phase.mode : null;

    const lock = useCallback(() => {
      generation.current += 1;
      inFlight.current = new Set();
      setWorkflows([]);
      dispatch({ type: 'reset' });
      setSigningOut(false);
      setPhase({ name: 'locked' });
    }, []);

    // Session gate, then catalog: on first load and again after a sign-in.
    const open = useCallback(() => {
      generation.current += 1;
      const gen = generation.current;
      inFlight.current = new Set();
      setWorkflows([]);
      dispatch({ type: 'reset' });
      setSigningOut(false);
      setPhase({ name: 'loading' });
      api.openConsole().then(
        (opened) => {
          if (gen !== generation.current) return;
          setWorkflows(opened.workflows);
          setPhase({ name: 'ready', mode: opened.session.mode });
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

    useEffect(() => {
      if (started.current) {
        return;
      }
      started.current = true;
      open();
    }, [open]);

    // One explicit click, at most one request; never retried.
    const onRun = useCallback(
      (workflow, confirm) => {
        if (inFlight.current.has(workflow.id)) {
          return;
        }
        const gen = generation.current;
        const pending = inFlight.current;
        pending.add(workflow.id);
        dispatch({ type: 'start', id: workflow.id, kind: workflow.kind, mode });
        api.performAction(workflow, { confirm: confirm === true }).then(
          (result) => {
            if (gen !== generation.current) return;
            pending.delete(workflow.id);
            dispatch({ type: 'success', id: workflow.id, kind: workflow.kind, result });
          },
          (error) => {
            if (gen !== generation.current) return;
            pending.delete(workflow.id);
            const failure = describeFailure(error, mode);
            if (failure.lock) {
              lock();
              return;
            }
            dispatch({ type: 'failure', id: workflow.id, tone: failure.tone, text: failure.text });
          },
        );
      },
      [lock, mode],
    );

    const onConfirm = useCallback((id, checked) => {
      dispatch({ type: 'confirm', id, checked });
    }, []);

    // One DELETE of the session, then lock whatever the outcome.
    const onSignOut = useCallback(() => {
      const gen = generation.current;
      setSigningOut(true);
      const done = () => {
        if (gen === generation.current) lock();
      };
      api.signOut().then(done, done);
    }, [lock]);

    if (phase.name === 'locked') {
      return h(
        'main',
        null,
        h(
          'section',
          { className: 'panel locked', 'aria-labelledby': 'locked-title' },
          h('h1', { id: 'locked-title' }, MESSAGES.lockedHeading),
          h('p', null, MESSAGES.locked),
          h(SignInForm, { onSignedIn: open }),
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
    return h(Catalog, { workflows, actions, mode, signingOut, onRun, onConfirm, onSignOut });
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
