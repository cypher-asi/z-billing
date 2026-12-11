// Operator console API client.
//
// Contract: same-origin fixed paths only, `redirect: 'error'`,
// `credentials: 'same-origin'`, and no automatic retries of any request.
// The only request that ever carries an Authorization header is signIn(): one
// POST of the session with a zero sign in access token, either pasted by the
// operator or read from zauth's `zid.session` in this origin's localStorage
// (readZidSession). zpay never writes a token anywhere (no localStorage,
// sessionStorage or cookies from JS); the server answers a good token with an
// HttpOnly cookie, and every other request is authenticated by that cookie
// alone. The only storage write is clearZidSession() on sign-out. Importable
// in Node: nothing here touches the DOM or `window` at import time; the caller
// injects `fetch` and the storage.
//
// The zero sign in redirect flow (authorization code with PKCE) runs entirely
// on the server: the console only asks whether it is configured
// (getSignInOptions) and links to SIGN_IN_START_PATH as a normal navigation.
// The code, PKCE verifier and token never reach JavaScript.

export const SESSION_PATH = '/operator/api/session';
export const WORKFLOWS_PATH = '/operator/api/workflows';
export const ACTIONS_PATH = '/operator/api/actions/';
/** Whether the zero sign in redirect flow is configured: `{"redirect": bool}`. */
export const SIGN_IN_OPTIONS_PATH = '/operator/api/sign-in';
/** Starts the redirect flow: a top-level navigation, never fetched. */
export const SIGN_IN_START_PATH = '/operator/api/sign-in/start';
/** The `sign_in` values the callback redirects back with, besides success. */
export const SIGN_IN_RESULTS = Object.freeze([
  'cancelled',
  'invalid_request',
  'not_signed_in',
  'not_an_operator',
  'unavailable',
]);
const NO_REDIRECT = Object.freeze({ redirect: false });
const WITH_REDIRECT = Object.freeze({ redirect: true });

export const SESSION_MODES = Object.freeze(['live', 'fixture']);
export const WORKFLOW_KINDS = Object.freeze(['read', 'write', 'protocol', 'blocked']);
export const WORKFLOW_ID_PATTERN = /^[a-z0-9-]+$/;
const MAX_ID_LENGTH = 80;

/** The only hosts an action result may link to: Stripe-hosted Checkout and Customer Portal. */
export const STRIPE_HOSTS = Object.freeze(['checkout.stripe.com', 'billing.stripe.com']);
const MAX_URL_LENGTH = 4096;

export const ACCESS_TOKEN_PATTERN = /^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/;
export const MAX_ACCESS_TOKEN_LENGTH = 8192;
const MAX_SERVER_MESSAGE_LENGTH = 300;

/**
 * zauth's session in localStorage: the key and JSON shape its web app writes
 * after a zero sign in (zauth web/src/session/storage.ts at 3330f42):
 * {accessToken, refreshToken, sessionId, machineId, expiresAt (ms since the
 * epoch), method, signedInAt?}. zpay reads only `accessToken` and `expiresAt`.
 */
export const ZID_SESSION_KEY = 'zid.session';
const MAX_ZID_SESSION_LENGTH = 32768;
/** A stored token this close to `expiresAt` counts as expired: the exchange and the catalog load need it to still be valid. */
export const ZID_EXPIRY_MARGIN_MS = 10_000;

// Every failure is an OperatorApiError carrying the HTTP status (or null when
// no HTTP response was received or nothing was sent). `serverMessage` is the
// server's plain-text `message` for a 4xx (other than 401/403) or 5xx, or null.
export class OperatorApiError extends Error {
  constructor(message, { status = null, cause, serverMessage = null } = {}) {
    super(message, cause === undefined ? undefined : { cause });
    this.name = new.target.name;
    this.status = status;
    this.serverMessage = typeof serverMessage === 'string' ? serverMessage : null;
  }
}

/** HTTP 401 from any endpoint. The console must lock. */
export class UnauthorizedError extends OperatorApiError {}

/** The session gate failed (non-200, malformed, unknown mode, not verified/authorized). The console must lock. */
export class SessionRejectedError extends OperatorApiError {}

/** HTTP 403 from an action. `sessionRechecked` is true once the session was re-verified as still valid. */
export class ForbiddenError extends OperatorApiError {
  constructor(message, { sessionRechecked = false, cause } = {}) {
    super(message, { status: 403, cause });
    this.sessionRechecked = sessionRechecked === true;
  }
}

/** The workflow catalog was not a valid array of safe workflows. Nothing from it may be shown. */
export class InvalidCatalogError extends OperatorApiError {}

/** The client refused to send the request (unsafe id, no action for this kind, unconfirmed write, malformed token). */
export class RequestRefusedError extends OperatorApiError {}

/** A definite 4xx rejection (other than 401/403). */
export class RejectedError extends OperatorApiError {}

/** Network failure, redirect, 5xx or unreadable response: the outcome is unknown. Never retried. */
export class UncertainResultError extends OperatorApiError {}

/** True when the error means the console must lock and clear everything. */
export function locksConsole(error) {
  return error instanceof UnauthorizedError || error instanceof SessionRejectedError;
}

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function own(object, key) {
  return Object.hasOwn(object, key) ? object[key] : undefined;
}

function isNonEmptyString(value) {
  return typeof value === 'string' && value.trim().length > 0;
}

export function isSafeWorkflowId(id) {
  return typeof id === 'string' && id.length <= MAX_ID_LENGTH && WORKFLOW_ID_PATTERN.test(id);
}

/** The trimmed token when it looks like a JWT (three base64url parts), else null. */
export function normalizeAccessToken(token) {
  if (typeof token !== 'string') {
    return null;
  }
  const value = token.trim();
  if (value.length === 0 || value.length > MAX_ACCESS_TOKEN_LENGTH || !ACCESS_TOKEN_PATTERN.test(value)) {
    return null;
  }
  return value;
}

/** zauth's isSession check: the four string fields and a numeric expiresAt. */
export function isZidSession(value) {
  return (
    isPlainObject(value) &&
    typeof own(value, 'accessToken') === 'string' &&
    typeof own(value, 'refreshToken') === 'string' &&
    typeof own(value, 'sessionId') === 'string' &&
    typeof own(value, 'machineId') === 'string' &&
    typeof own(value, 'expiresAt') === 'number'
  );
}

const ZID_ABSENT = Object.freeze({ status: 'absent' });
const ZID_INVALID = Object.freeze({ status: 'invalid' });
const ZID_EXPIRED = Object.freeze({ status: 'expired' });

/**
 * Classify a `zid.session` JSON string: { status: 'present', accessToken,
 * expiresAt } when it has zauth's shape, a well-formed token and at least
 * ZID_EXPIRY_MARGIN_MS left; otherwise { status: 'invalid' } or
 * { status: 'expired' }. The token is checked only locally here; the server
 * verifies it.
 */
export function parseZidSession(raw, now = Date.now()) {
  if (typeof raw !== 'string' || raw.length > MAX_ZID_SESSION_LENGTH) {
    return ZID_INVALID;
  }
  let value;
  try {
    value = JSON.parse(raw);
  } catch {
    return ZID_INVALID;
  }
  if (!isZidSession(value) || !Number.isFinite(value.expiresAt)) {
    return ZID_INVALID;
  }
  if (value.expiresAt - ZID_EXPIRY_MARGIN_MS <= now) {
    return ZID_EXPIRED;
  }
  const accessToken = normalizeAccessToken(value.accessToken);
  if (accessToken === null) {
    return ZID_INVALID;
  }
  return Object.freeze({ status: 'present', accessToken, expiresAt: value.expiresAt });
}

/**
 * Read zauth's `zid.session` from a Storage (this origin's localStorage).
 * A missing storage, a storage that throws or an empty value is 'absent';
 * otherwise see parseZidSession. Nothing is written.
 */
export function readZidSession(storage, now = Date.now()) {
  let raw;
  try {
    raw = storage ? storage.getItem(ZID_SESSION_KEY) : null;
  } catch {
    return ZID_ABSENT;
  }
  if (raw === null || raw === undefined || raw === '') {
    return ZID_ABSENT;
  }
  return parseZidSession(raw, now);
}

/**
 * Forget zauth's `zid.session` in this origin, as zauth's own sign-out does.
 * Returns false when the storage refused; the server cookie is cleared
 * separately, so a refusal leaves at most a token that expires on its own.
 */
export function clearZidSession(storage) {
  try {
    storage?.removeItem(ZID_SESSION_KEY);
    return true;
  } catch {
    return false;
  }
}

/**
 * The access token in what the operator pasted: a raw access token, or a
 * whole `zid.session` value (JSON) as zero sign in stores it. Returns the
 * same shape as parseZidSession ('present', 'invalid' or 'expired').
 */
export function accessTokenFromInput(text, now = Date.now()) {
  if (typeof text !== 'string') {
    return ZID_INVALID;
  }
  const value = text.trim();
  if (value.startsWith('{')) {
    return parseZidSession(value, now);
  }
  const accessToken = normalizeAccessToken(value);
  return accessToken === null ? ZID_INVALID : Object.freeze({ status: 'present', accessToken });
}

/**
 * The normalized href when value is an https: URL on exactly checkout.stripe.com
 * or billing.stripe.com with no userinfo and no explicit port (not even :443);
 * otherwise null.
 */
export function verifiedStripeUrl(value) {
  if (typeof value !== 'string' || value.length > MAX_URL_LENGTH) {
    return null;
  }
  let url;
  try {
    url = new URL(value);
  } catch {
    return null;
  }
  if (
    url.protocol !== 'https:' ||
    url.username !== '' ||
    url.password !== '' ||
    url.port !== '' ||
    !STRIPE_HOSTS.includes(url.hostname) ||
    // The raw text must start with exactly scheme, host and '/': this refuses
    // ':443', empty userinfo ('@'), backslashes, whitespace and case tricks
    // that the URL parser would otherwise normalize away.
    !value.startsWith(`${url.protocol}//${url.hostname}/`)
  ) {
    return null;
  }
  return url.href;
}

/** Validate a parsed catalog; returns a frozen copy holding only the known fields. */
export function validateCatalog(body) {
  if (!Array.isArray(body)) {
    throw new InvalidCatalogError('Workflow catalog is not an array.', { status: 200 });
  }
  const seen = new Set();
  const workflows = body.map((item, index) => {
    const where = `Workflow catalog entry ${index}`;
    if (!isPlainObject(item)) {
      throw new InvalidCatalogError(`${where} is not an object.`, { status: 200 });
    }
    const id = own(item, 'id');
    if (!isSafeWorkflowId(id)) {
      throw new InvalidCatalogError(`${where} has an unsafe or missing id.`, { status: 200 });
    }
    if (seen.has(id)) {
      throw new InvalidCatalogError(`${where} repeats the id ${id}.`, { status: 200 });
    }
    seen.add(id);
    const kind = own(item, 'kind');
    if (!WORKFLOW_KINDS.includes(kind)) {
      throw new InvalidCatalogError(`${where} (${id}) has an unknown kind.`, { status: 200 });
    }
    for (const field of ['title', 'category', 'description', 'evidence']) {
      if (!isNonEmptyString(own(item, field))) {
        throw new InvalidCatalogError(`${where} (${id}) has a missing or empty ${field}.`, { status: 200 });
      }
    }
    const routes = own(item, 'routes');
    if (!Array.isArray(routes) || !routes.every(isNonEmptyString)) {
      throw new InvalidCatalogError(`${where} (${id}) routes must be an array of strings.`, { status: 200 });
    }
    return Object.freeze({
      id,
      title: item.title,
      category: item.category,
      kind,
      description: item.description,
      evidence: item.evidence,
      routes: Object.freeze([...routes]),
    });
  });
  return Object.freeze(workflows);
}

async function send(fetchImpl, path, init) {
  let response;
  try {
    response = await fetchImpl(path, {
      ...init,
      redirect: 'error',
      credentials: 'same-origin',
      cache: 'no-store',
    });
  } catch (cause) {
    throw new UncertainResultError('No response was received (network failure or redirect).', { cause });
  }
  if (!response || typeof response.status !== 'number') {
    throw new UncertainResultError('The response could not be read.');
  }
  if (response.redirected === true || response.type === 'opaqueredirect') {
    throw new UncertainResultError('The request was redirected.', { status: response.status || null });
  }
  return response;
}

async function readJson(response) {
  try {
    return { ok: true, value: JSON.parse(await response.text()) };
  } catch (cause) {
    return { ok: false, cause };
  }
}

/**
 * The plain-text `message` of a 4xx (other than 401/403) or 5xx JSON error
 * body, trimmed, when it is a non-empty string of at most 300 characters;
 * otherwise null. It is shown as text only, never as HTML.
 */
async function serverMessageOf(response) {
  const { status } = response;
  if (status < 400 || status > 599 || status === 401 || status === 403) {
    return null;
  }
  const parsed = await readJson(response);
  if (!parsed.ok || !isPlainObject(parsed.value)) {
    return null;
  }
  const message = own(parsed.value, 'message');
  if (typeof message !== 'string' || message.length > MAX_SERVER_MESSAGE_LENGTH || message.trim().length === 0) {
    return null;
  }
  return message.trim();
}

function statusError(status, what, serverMessage = null) {
  if (status >= 400 && status < 500) {
    return new RejectedError(`${what} was rejected (HTTP ${status}).`, { status, serverMessage });
  }
  return new UncertainResultError(`${what} returned HTTP ${status}.`, { status, serverMessage });
}

/** Shared session rule for GET and POST of the session: 200 with an exact verified, authorized live or fixture body. */
async function acceptSession(response, what) {
  const { status } = response;
  if (status === 401) {
    throw new UnauthorizedError(`${what} answered: not signed in (HTTP 401).`, { status });
  }
  if (status !== 200) {
    throw new SessionRejectedError(`${what} returned HTTP ${status}.`, {
      status,
      serverMessage: await serverMessageOf(response),
    });
  }
  const parsed = await readJson(response);
  if (!parsed.ok) {
    throw new SessionRejectedError(`${what} response was not JSON.`, { status, cause: parsed.cause });
  }
  const body = parsed.value;
  if (
    !isPlainObject(body) ||
    !SESSION_MODES.includes(own(body, 'mode')) ||
    own(body, 'identityVerified') !== true ||
    own(body, 'operatorAuthorized') !== true
  ) {
    throw new SessionRejectedError('This is not a verified, authorized live or fixture session.', { status });
  }
  return Object.freeze({ mode: body.mode, identityVerified: true, operatorAuthorized: true });
}

/**
 * Build the API client around an injected fetch (in the browser, pass a
 * wrapper around window.fetch). Each function sends at most the requests
 * documented on it and never retries.
 */
export function createOperatorApi(fetchImpl) {
  if (typeof fetchImpl !== 'function') {
    throw new TypeError('createOperatorApi requires a fetch function.');
  }

  /** One GET of the session. Resolves only for an authorized live or fixture session. */
  async function checkSession() {
    let response;
    try {
      response = await send(fetchImpl, SESSION_PATH, {
        method: 'GET',
        headers: { Accept: 'application/json' },
      });
    } catch (cause) {
      throw new SessionRejectedError('The session could not be verified.', { status: cause.status ?? null, cause });
    }
    return acceptSession(response, 'The session check');
  }

  /**
   * Exchange a pasted zero sign in access token for the server's HttpOnly
   * session cookie: nothing is sent unless the token looks like a JWT, then
   * exactly one POST of the session with `Authorization: Bearer <token>` and
   * no body. The 200 body is validated exactly like checkSession. The token
   * is not kept anywhere and never appears in an error message.
   */
  async function signIn(token) {
    const value = normalizeAccessToken(token);
    if (value === null) {
      throw new RequestRefusedError('Refused: that is not a well-formed access token.');
    }
    let response;
    try {
      response = await send(fetchImpl, SESSION_PATH, {
        method: 'POST',
        headers: { Accept: 'application/json', Authorization: `Bearer ${value}` },
      });
    } catch (cause) {
      throw new SessionRejectedError('Sign in could not be completed.', { status: cause.status ?? null, cause });
    }
    return acceptSession(response, 'Sign in');
  }

  /** One DELETE of the session (sign out). Resolves on 204 or 200. */
  async function signOut() {
    const response = await send(fetchImpl, SESSION_PATH, {
      method: 'DELETE',
      headers: { Accept: 'application/json' },
    });
    const { status } = response;
    if (status === 204 || status === 200) {
      return;
    }
    throw statusError(status, 'Sign out', await serverMessageOf(response));
  }

  /** One GET of the catalog. Callers must verify the session first (see openConsole). */
  async function loadWorkflows() {
    const response = await send(fetchImpl, WORKFLOWS_PATH, {
      method: 'GET',
      headers: { Accept: 'application/json' },
    });
    const { status } = response;
    if (status === 401) {
      throw new UnauthorizedError('Not signed in (HTTP 401).', { status });
    }
    if (status === 403) {
      throw new SessionRejectedError('The workflow catalog was refused (HTTP 403).', { status });
    }
    if (status !== 200) {
      throw statusError(status, 'The workflow catalog request', await serverMessageOf(response));
    }
    const parsed = await readJson(response);
    if (!parsed.ok) {
      throw new InvalidCatalogError('The workflow catalog was not JSON.', { status, cause: parsed.cause });
    }
    return validateCatalog(parsed.value);
  }

  /** Session gate, then catalog. The catalog is never requested unless the session passed. */
  async function openConsole() {
    const session = await checkSession();
    const workflows = await loadWorkflows();
    return { session, workflows };
  }

  /**
   * Exactly one POST for a read or confirmed write; nothing is sent for
   * protocol/blocked workflows, unsafe ids, or writes without confirm === true.
   * Resolves to { status, evidence, url? }; `url` is present only when the
   * server sent one that verifiedStripeUrl accepts. Any other `url` makes
   * the result unverifiable.
   */
  async function runAction(workflow, { confirm = false } = {}) {
    if (!isPlainObject(workflow) || !isSafeWorkflowId(own(workflow, 'id'))) {
      throw new RequestRefusedError('Refused: the workflow id is not safe.');
    }
    let body;
    if (workflow.kind === 'read') {
      body = { confirm: false };
    } else if (workflow.kind === 'write') {
      if (confirm !== true) {
        throw new RequestRefusedError('Refused: a write action needs explicit confirmation.');
      }
      body = { confirm: true };
    } else {
      throw new RequestRefusedError('Refused: this workflow has no console action.');
    }
    const response = await send(fetchImpl, ACTIONS_PATH + workflow.id, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
      body: JSON.stringify(body),
    });
    const { status } = response;
    if (status === 401) {
      throw new UnauthorizedError('Not signed in (HTTP 401).', { status });
    }
    if (status === 403) {
      throw new ForbiddenError('The server denied this action (HTTP 403).');
    }
    if (status !== 200) {
      throw statusError(status, 'The action', await serverMessageOf(response));
    }
    const parsed = await readJson(response);
    const result = parsed.ok ? parsed.value : undefined;
    if (!isPlainObject(result) || !isNonEmptyString(own(result, 'status')) || typeof own(result, 'evidence') !== 'string') {
      throw new UncertainResultError('The action response could not be verified.', { status, cause: parsed.cause });
    }
    if (!Object.hasOwn(result, 'url')) {
      return Object.freeze({ status: result.status, evidence: result.evidence });
    }
    const url = verifiedStripeUrl(result.url);
    if (url === null) {
      throw new UncertainResultError('The action response carried a link that is not a Stripe-hosted page.', { status });
    }
    return Object.freeze({ status: result.status, evidence: result.evidence, url });
  }

  /**
   * runAction, plus the 403 rule: re-check the session exactly once (the action
   * is never re-sent). Still valid -> ForbiddenError with sessionRechecked;
   * otherwise the session error propagates and the console must lock.
   */
  async function performAction(workflow, options) {
    try {
      return await runAction(workflow, options);
    } catch (error) {
      if (!(error instanceof ForbiddenError)) {
        throw error;
      }
      await checkSession();
      throw new ForbiddenError(error.message, { sessionRechecked: true, cause: error });
    }
  }

  /**
   * One GET of the sign-in options. Resolves to { redirect: true } only for
   * a 200 whose body is exactly {"redirect": true}; anything else, failures
   * included, is { redirect: false }, so the token form always remains.
   * Never rejects and never retries.
   */
  async function getSignInOptions() {
    try {
      const response = await send(fetchImpl, SIGN_IN_OPTIONS_PATH, {
        method: 'GET',
        headers: { Accept: 'application/json' },
      });
      if (response.status !== 200) {
        return NO_REDIRECT;
      }
      const parsed = await readJson(response);
      const body = parsed.ok ? parsed.value : null;
      const exact = isPlainObject(body) && Object.keys(body).length === 1 && own(body, 'redirect') === true;
      return exact ? WITH_REDIRECT : NO_REDIRECT;
    } catch {
      return NO_REDIRECT;
    }
  }

  return Object.freeze({
    checkSession,
    signIn,
    signOut,
    getSignInOptions,
    loadWorkflows,
    openConsole,
    runAction,
    performAction,
  });
}
