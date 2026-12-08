// Operator console API client.
//
// Contract: same-origin fixed paths only, `redirect: 'error'`,
// `credentials: 'same-origin'`, no tokens or Authorization headers, and no
// automatic retries of any request. Importable in Node: nothing here touches
// the DOM or `window` at import time; the caller injects `fetch`.

export const SESSION_PATH = '/operator/api/session';
export const WORKFLOWS_PATH = '/operator/api/workflows';
export const ACTIONS_PATH = '/operator/api/actions/';

export const WORKFLOW_KINDS = Object.freeze(['read', 'write', 'protocol', 'blocked']);
export const WORKFLOW_ID_PATTERN = /^[a-z0-9-]+$/;
const MAX_ID_LENGTH = 80;

// Every failure is an OperatorApiError carrying the HTTP status (or null when
// no HTTP response was received or nothing was sent).
export class OperatorApiError extends Error {
  constructor(message, { status = null, cause } = {}) {
    super(message, cause === undefined ? undefined : { cause });
    this.name = new.target.name;
    this.status = status;
  }
}

/** HTTP 401 from any endpoint. The console must lock. */
export class UnauthorizedError extends OperatorApiError {}

/** The session gate failed (non-200, malformed, not fixture/verified/authorized). The console must lock. */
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

/** The client refused to send the request (unsafe id, no action for this kind, unconfirmed write). */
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

function statusError(status, what) {
  if (status >= 400 && status < 500) {
    return new RejectedError(`${what} was rejected (HTTP ${status}).`, { status });
  }
  return new UncertainResultError(`${what} returned HTTP ${status}.`, { status });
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

  /** One GET of the session. Resolves only for an authorized fixture session. */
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
    const { status } = response;
    if (status === 401) {
      throw new UnauthorizedError('Not signed in (HTTP 401).', { status });
    }
    if (status !== 200) {
      throw new SessionRejectedError(`The session check returned HTTP ${status}.`, { status });
    }
    const parsed = await readJson(response);
    if (!parsed.ok) {
      throw new SessionRejectedError('The session response was not JSON.', { status, cause: parsed.cause });
    }
    const body = parsed.value;
    if (
      !isPlainObject(body) ||
      own(body, 'mode') !== 'fixture' ||
      own(body, 'identityVerified') !== true ||
      own(body, 'operatorAuthorized') !== true
    ) {
      throw new SessionRejectedError('This is not a verified, authorized fixture session.', { status });
    }
    return Object.freeze({ mode: 'fixture', identityVerified: true, operatorAuthorized: true });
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
      throw statusError(status, 'The workflow catalog request');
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
        throw new RequestRefusedError('Refused: a write simulation needs explicit confirmation.');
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
      throw new ForbiddenError('The fixture denied this action (HTTP 403).');
    }
    if (status !== 200) {
      throw statusError(status, 'The action');
    }
    const parsed = await readJson(response);
    const result = parsed.ok ? parsed.value : undefined;
    if (!isPlainObject(result) || !isNonEmptyString(own(result, 'status')) || typeof own(result, 'evidence') !== 'string') {
      throw new UncertainResultError('The action response could not be verified.', { status, cause: parsed.cause });
    }
    return Object.freeze({ status: result.status, evidence: result.evidence });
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

  return Object.freeze({ checkSession, loadWorkflows, openConsole, runAction, performAction });
}
