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
//
// Signing in (startConsole): the HttpOnly cookie session first (which is also
// where the zero sign in redirect flow lands); when that locks, zauth's
// `zid.session` in this origin's localStorage is exchanged once with no
// prompt; otherwise the zero sign in screen, drawn like zauth.zero.tech
// (AuthLayout, SignInForm; styles under .zid in style.css), with "Continue
// with zero sign in" when the server reports the redirect flow is configured.

import {
  ForbiddenError,
  InvalidCatalogError,
  RejectedError,
  RequestRefusedError,
  SIGN_IN_START_PATH,
  SessionRejectedError,
  UnauthorizedError,
  accessTokenFromInput,
  clearZidSession,
  createOperatorApi,
  locksConsole,
  readZidSession,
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

/** The zero sign in display name, exactly as shown (never uppercased). */
export const DISPLAY_NAME = 'zero sign in';

export const SIGN_IN_MESSAGES = Object.freeze({
  title: 'Sign in',
  subtitle: 'to the zpay operator console',
  checking: 'Checking your zero sign in session…',
  label: 'Access token',
  hint: 'Paste a zero sign in access token, or the zid.session value zero sign in keeps in your browser. It is sent once and never stored.',
  button: 'Sign in',
  pendingButton: 'Signing in…',
  operatorsOnly: 'Only zero sign in identities with the zpay operator grant can open the console.',
  footer: 'zero sign in by zero.tech',
  footerApp: 'zpay operator console',
  caption: 'one identity for zero.tech apps',
  expired: 'Your zero sign in session has expired. Sign in again to continue.',
  sessionEnded: 'Your session ended. The workflow catalog and all evidence shown were cleared. Sign in again to continue.',
  signedOut: 'You are signed out of the zpay operator console.',
  unauthorized: 'zero sign in did not accept this token (expired, revoked or for another audience).',
  notOperator: 'Signed in, but this identity is not an authorized operator.',
  unavailable: 'zero sign in could not be checked right now. Try again later.',
  refused: 'That does not look like an access token. Nothing was sent.',
  failed: 'Sign in could not be completed. The request was not retried.',
  continueWith: 'Continue with zero sign in',
  orToken: 'Or use an access token',
  cancelled: 'Sign in was cancelled at zero sign in.',
  invalidRequest: 'That sign-in could not be completed (it expired or was already used). Start again.',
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

/**
 * The locked phase: an optional { tone, text } notice for the sign-in screen,
 * and whether the zero sign in redirect ("Continue with zero sign in") is on.
 */
export function lockedPhase(notice = null, redirect = false) {
  return Object.freeze({ name: 'locked', notice, redirect: redirect === true });
}

function readyPhase(session, workflows, via) {
  return Object.freeze({ name: 'ready', mode: session.mode, workflows, via });
}

function openFailurePhase(error) {
  return locksConsole(error)
    ? lockedPhase()
    : Object.freeze({ name: 'unavailable', text: catalogFailureText(error) });
}

/** The query parameter the sign-in callback redirects back with. */
export const SIGN_IN_RESULT_PARAM = 'sign_in';

const SIGN_IN_RESULT_NOTICES = Object.freeze({
  cancelled: Object.freeze({ tone: 'info', text: SIGN_IN_MESSAGES.cancelled }),
  invalid_request: Object.freeze({ tone: 'error', text: SIGN_IN_MESSAGES.invalidRequest }),
  not_signed_in: Object.freeze({ tone: 'error', text: SIGN_IN_MESSAGES.unauthorized }),
  not_an_operator: Object.freeze({ tone: 'error', text: SIGN_IN_MESSAGES.notOperator }),
  unavailable: Object.freeze({ tone: 'error', text: SIGN_IN_MESSAGES.unavailable }),
});

/**
 * The notice for the `sign_in` result in a location search string (as the
 * redirect callback sends back), or null for none or an unknown value.
 */
export function signInResultNotice(search) {
  let value;
  try {
    value = new URLSearchParams(typeof search === 'string' ? search : '').get(SIGN_IN_RESULT_PARAM);
  } catch {
    return null;
  }
  return value !== null && Object.hasOwn(SIGN_IN_RESULT_NOTICES, value) ? SIGN_IN_RESULT_NOTICES[value] : null;
}

/** Cookie session, then zauth's stored session; see startConsole. */
async function openWithoutPrompt(api, storage, now) {
  try {
    const opened = await api.openConsole();
    return readyPhase(opened.session, opened.workflows, 'cookie');
  } catch (error) {
    if (!locksConsole(error)) {
      return openFailurePhase(error);
    }
  }
  const saved = readZidSession(storage, now());
  if (saved.status === 'expired') {
    return lockedPhase({ tone: 'warning', text: SIGN_IN_MESSAGES.expired });
  }
  if (saved.status !== 'present') {
    return lockedPhase();
  }
  let session;
  try {
    session = await api.signIn(saved.accessToken);
  } catch (error) {
    return lockedPhase({ tone: 'error', text: signInFailureText(error) });
  }
  try {
    return readyPhase(session, await api.loadWorkflows(), 'zid.session');
  } catch (error) {
    return openFailurePhase(error);
  }
}

/**
 * The first phase of a page load, with no prompt:
 *
 * 1. The cookie session: api.openConsole() (session check, then catalog).
 *    This is also where the redirect flow lands: its callback sets the
 *    cookie and sends the browser to /operator.
 * 2. When that locks, zauth's `zid.session` in `storage` (same-site
 *    fallback): a present, unexpired, well-formed token is exchanged once
 *    (api.signIn, one bearer POST), then the catalog is loaded. The server
 *    checks the token as for any zero sign in token (audience, freshness,
 *    introspection) and the operator grant (OPERATOR_IDENTITY_IDS).
 * 3. Otherwise the locked phase: no notice when there is no stored session
 *    (or it is not zauth's shape), an expired notice when it has expired,
 *    and the server's refusal (401, 403, 503) when the exchange failed.
 *    `resultNotice` (the redirect callback's outcome) fills an empty notice.
 *    One GET of the sign-in options decides whether the redirect is offered.
 *
 * Resolves to { name: 'ready', mode, workflows, via: 'cookie' | 'zid.session' },
 * { name: 'locked', notice, redirect } or { name: 'unavailable', text };
 * never rejects.
 */
export async function startConsole(api, { storage = null, now = Date.now, resultNotice = null } = {}) {
  const phase = await openWithoutPrompt(api, storage, now);
  if (phase.name !== 'locked') {
    return phase;
  }
  const options = typeof api.getSignInOptions === 'function' ? await api.getSignInOptions() : null;
  return lockedPhase(phase.notice ?? resultNotice, options?.redirect === true);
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

/**
 * Build the root component around a React instance and an operator API
 * client. `storage` is where zauth's `zid.session` is read and, on sign-out,
 * cleared (the browser's localStorage, or null); `now` is the clock.
 */
export function createConsole(React, api, { storage = null, now = Date.now, resultNotice = null } = {}) {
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

  // zauth's mark: an outlined square with a Z through it, in the text colour.
  function LogoMark({ className }) {
    return h(
      'svg',
      { className, viewBox: '0 0 32 32', fill: 'none', 'aria-hidden': 'true', focusable: 'false' },
      h('rect', { x: '1', y: '1', width: '30', height: '30', stroke: 'currentColor', strokeOpacity: '0.35', strokeWidth: '1.5' }),
      h('path', {
        d: 'M9.5 10h13l-13 12h13',
        stroke: 'currentColor',
        strokeWidth: '2.5',
        strokeLinecap: 'square',
        strokeLinejoin: 'miter',
      }),
    );
  }

  // zauth's AuthLayout: one bordered card, the wordmark on top, the step at
  // the bottom, a footnote row, and a decorative panel from 768px up.
  function AuthLayout({ children }) {
    return h(
      'div',
      { className: 'zid auth' },
      h(
        'main',
        { className: 'auth-card' },
        h(
          'div',
          { className: 'auth-pane' },
          h(
            'a',
            { href: '/operator', className: 'brand auth-home', 'aria-label': `${DISPLAY_NAME}, zpay operator console` },
            h(
              'span',
              { className: 'wordmark' },
              h(LogoMark, { className: 'wordmark-mark' }),
              h('span', { className: 'wordmark-name' }, DISPLAY_NAME),
            ),
          ),
          h('div', { className: 'auth-body' }, children),
          h(
            'div',
            { className: 'auth-foot' },
            h('span', null, SIGN_IN_MESSAGES.footer),
            h('span', { className: 'footer-links' }, h('span', null, SIGN_IN_MESSAGES.footerApp)),
          ),
        ),
        h(
          'div',
          { className: 'auth-art', 'aria-hidden': 'true' },
          h('div', { className: 'auth-art-grid' }),
          h('div', { className: 'auth-art-glow' }),
          h(LogoMark, { className: 'auth-art-mark' }),
          h(
            'p',
            { className: 'auth-art-caption' },
            h('span', { className: 'auth-art-name' }, DISPLAY_NAME),
            h('span', null, SIGN_IN_MESSAGES.caption),
          ),
        ),
      ),
    );
  }

  function Heading({ id, children }) {
    return h('h1', { id, className: 'zui-heading zui-heading-1 zui-heading-primary' }, children);
  }

  function LoadingScreen() {
    return h(
      AuthLayout,
      null,
      h(Heading, null, SIGN_IN_MESSAGES.title),
      h('p', null, SIGN_IN_MESSAGES.subtitle),
      h(
        'div',
        { className: 'loading', role: 'status' },
        h('div', { className: 'zui-spinner zui-spinner-sm', 'aria-hidden': 'true' }),
        SIGN_IN_MESSAGES.checking,
      ),
    );
  }

  // The notice or error above the field. Always rendered (empty when there is
  // nothing to say) so screen readers hear the text when it arrives.
  function SignInAlert({ shown }) {
    const tone = shown ? shown.tone : 'error';
    return h(
      'div',
      { className: `alert alert-${tone}`, role: tone === 'error' ? 'alert' : 'status' },
      shown ? shown.text : '',
    );
  }

  // The sign-in step. The token is read from an uncontrolled field, which is
  // cleared at once; it is never held in React state or stored anywhere. Only
  // whether the field is empty is kept, to enable the button as zauth does.
  function SignInForm({ notice, redirect, onSignedIn }) {
    const field = useRef(null);
    const busy = useRef(false);
    const [pending, setPending] = useState(false);
    const [filled, setFilled] = useState(false);
    const [failure, setFailure] = useState('');

    // CSP form-action 'none': the native submission is always prevented.
    const onSubmit = (event) => {
      event.preventDefault();
      if (busy.current) {
        return;
      }
      const input = field.current;
      const parsed = accessTokenFromInput(input ? input.value : '', now());
      if (input) {
        input.value = '';
      }
      setFilled(false);
      if (parsed.status !== 'present') {
        setFailure(parsed.status === 'expired' ? SIGN_IN_MESSAGES.expired : SIGN_IN_MESSAGES.refused);
        return;
      }
      busy.current = true;
      setPending(true);
      setFailure('');
      api.signIn(parsed.accessToken).then(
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

    const form = h(
      'form',
      { className: 'sign-in-form', onSubmit, noValidate: true, 'aria-label': SIGN_IN_MESSAGES.label },
      h(
        'div',
        { className: 'field' },
        h('label', { htmlFor: 'access-token' }, SIGN_IN_MESSAGES.label),
        h('input', {
          id: 'access-token',
          ref: field,
          className: 'zui-input',
          type: 'password',
          autoComplete: 'off',
          autoCapitalize: 'none',
          spellCheck: false,
          disabled: pending,
          'aria-describedby': 'access-token-hint',
          onInput: (event) => setFilled(event.target.value.trim() !== ''),
        }),
        h('span', { id: 'access-token-hint', className: 'hint' }, SIGN_IN_MESSAGES.hint),
      ),
      h(
        'button',
        {
          type: 'submit',
          // With the redirect on, the redirect is the primary action (as in zauth).
          className: `zui-button zui-button-primary btn ${redirect ? 'btn-secondary' : 'btn-primary'} button-block`,
          disabled: pending || !filled,
          'aria-busy': pending || undefined,
        },
        pending ? h('div', { className: 'zui-spinner zui-spinner-sm', 'aria-hidden': 'true' }) : null,
        pending ? SIGN_IN_MESSAGES.pendingButton : SIGN_IN_MESSAGES.button,
      ),
      h('p', { className: 'zui-text zui-text-muted zui-text-sm spaced-top' }, SIGN_IN_MESSAGES.operatorsOnly),
    );

    return h(
      React.Fragment,
      null,
      h(Heading, { id: 'sign-in-title' }, SIGN_IN_MESSAGES.title),
      h('p', null, SIGN_IN_MESSAGES.subtitle),
      h(SignInAlert, { shown: failure === '' ? notice : { tone: 'error', text: failure } }),
      redirect ? h(RedirectSignIn) : null,
      redirect
        ? h(
            'section',
            { className: 'divided', 'aria-labelledby': 'token-title' },
            h('h2', { id: 'token-title' }, SIGN_IN_MESSAGES.orToken),
            form,
          )
        : form,
    );
  }

  // The redirect flow starts with a plain navigation: the server makes the
  // PKCE verifier and state and sends the browser on to zero sign in.
  function RedirectSignIn() {
    return h(
      'a',
      { href: SIGN_IN_START_PATH, className: 'zui-button zui-button-primary btn btn-primary button-block' },
      SIGN_IN_MESSAGES.continueWith,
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

    // Clear everything shown and start a new generation; returns it.
    const reset = useCallback(() => {
      generation.current += 1;
      inFlight.current = new Set();
      setWorkflows([]);
      dispatch({ type: 'reset' });
      setSigningOut(false);
      return generation.current;
    }, []);

    // Whether the redirect sign-in is offered: learned once per page load,
    // from the first locked phase or, after a lock from a ready console, from
    // one GET of the sign-in options.
    const redirect = useRef(null);

    const lock = useCallback(
      (notice = null) => {
        const gen = reset();
        setPhase(lockedPhase(notice, redirect.current === true));
        if (redirect.current !== null) {
          return;
        }
        api.getSignInOptions().then((options) => {
          redirect.current = options.redirect === true;
          if (gen === generation.current) setPhase(lockedPhase(notice, redirect.current));
        });
      },
      [reset],
    );

    const show = useCallback((next) => {
      if (next.name === 'ready') {
        setWorkflows(next.workflows);
      }
      setPhase(next);
    }, []);

    // First load: the cookie session, then zauth's stored session, with no prompt.
    const start = useCallback(() => {
      const gen = reset();
      setPhase({ name: 'loading' });
      startConsole(api, { storage, now, resultNotice }).then((next) => {
        if (next.name === 'locked') redirect.current = next.redirect;
        if (gen === generation.current) show(next);
      });
    }, [reset, show]);

    // After a sign-in on the form: session gate, then catalog.
    const open = useCallback(() => {
      const gen = reset();
      setPhase({ name: 'loading' });
      api.openConsole().then(
        (opened) => {
          if (gen !== generation.current) return;
          show({ name: 'ready', mode: opened.session.mode, workflows: opened.workflows });
        },
        (error) => {
          if (gen !== generation.current) return;
          if (locksConsole(error)) {
            lock({ tone: 'error', text: SIGN_IN_MESSAGES.failed });
            return;
          }
          setPhase({ name: 'unavailable', text: catalogFailureText(error) });
        },
      );
    }, [reset, show, lock]);

    useEffect(() => {
      if (started.current) {
        return;
      }
      started.current = true;
      start();
    }, [start]);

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
              lock({ tone: 'warning', text: SIGN_IN_MESSAGES.sessionEnded });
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

    // Forget zauth's stored session in this origin, then one DELETE of the
    // cookie session, then lock whatever the outcome.
    const onSignOut = useCallback(() => {
      const gen = generation.current;
      setSigningOut(true);
      clearZidSession(storage);
      const done = () => {
        if (gen === generation.current) lock({ tone: 'info', text: SIGN_IN_MESSAGES.signedOut });
      };
      api.signOut().then(done, done);
    }, [lock]);

    if (phase.name === 'locked') {
      return h(AuthLayout, null, h(SignInForm, { notice: phase.notice, redirect: phase.redirect, onSignedIn: open }));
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
      return h(LoadingScreen);
    }
    return h(Catalog, { workflows, actions, mode, signingOut, onRun, onConfirm, onSignOut });
  }

  return App;
}

/** This origin's localStorage, or null where reading it is refused. */
function browserStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/**
 * The redirect callback's outcome from this page's URL (`?sign_in=...`), then
 * the parameter is removed from the address bar so a reload does not repeat
 * the notice. Null when there is none or the location cannot be read.
 */
function takeSignInResult() {
  try {
    const { location, history } = globalThis;
    const notice = signInResultNotice(location.search);
    const url = new URL(location.href);
    if (url.searchParams.has(SIGN_IN_RESULT_PARAM)) {
      url.searchParams.delete(SIGN_IN_RESULT_PARAM);
      history.replaceState(history.state, '', `${url.pathname}${url.search}${url.hash}`);
    }
    return notice;
  } catch {
    return null;
  }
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
  const App = createConsole(React, api, { storage: browserStorage(), now: Date.now, resultNotice: takeSignInResult() });
  ReactDOM.createRoot(container).render(React.createElement(App));
}

boot();
