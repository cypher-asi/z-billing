/**
 * `/oauth/authorize`: a registered zero.tech app (zpay's operator console)
 * asks for a sign-in. A signed-in user is sent straight back with a code;
 * a signed-out user signs in here first and returns to this page. An
 * invalid request shows an error and never leaves zauth, unless the server
 * named the app's own exact redirect URI to report the error to.
 */
import { useEffect, useRef, useState } from 'react'
import { useLocation } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { AuthLayout } from '@/components/AuthLayout'
import { Button } from '@/components/Button'
import { ButtonLink } from '@/components/ButtonLink'
import { Loading } from '@/components/Loading'
import { PageTitle } from '@/components/PageTitle'
import { errorMessage } from '@/api/client'
import { approveAuthorize, checkAuthorize, type AuthorizeCheck } from '@/api/oauthAuthorize'
import { authorizeRequest, isRedirectFor, returnPath, type AuthorizeRequest } from '@/lib/authorizeRequest'
import { useSession } from '@/session/useSession'

type CheckState = { kind: 'loading' } | { kind: 'failed'; message: string } | AuthorizeCheck

export function OAuthAuthorize() {
  const location = useLocation()
  const [request] = useState(() => authorizeRequest(location.search))
  const check = useAuthorizeCheck(location.search)

  if (check.kind === 'loading') {
    return (
      <AuthLayout>
        <Loading label="Checking the sign-in request…" />
      </AuthLayout>
    )
  }
  if (check.kind === 'failed') return <Problem message={check.message} returnUrl={null} request={request} />
  if (check.kind === 'invalid' || !request) {
    const description = check.kind === 'invalid' ? check.description : 'A parameter is repeated.'
    const errorUrl = check.kind === 'invalid' ? check.errorUrl : null
    return <Problem message={description} returnUrl={errorUrl} request={request} />
  }
  return <Authorize check={check} request={request} from={returnPath(location.pathname, location.search)} />
}

function useAuthorizeCheck(search: string): CheckState {
  const [state, setState] = useState<CheckState>({ kind: 'loading' })
  useEffect(() => {
    let live = true
    checkAuthorize(search)
      .then((result) => live && setState(result))
      .catch((error: unknown) => live && setState({ kind: 'failed', message: errorMessage(error) }))
    return () => {
      live = false
    }
  }, [search])
  return state
}

interface AuthorizeProps {
  check: Extract<AuthorizeCheck, { kind: 'valid' }>
  request: AuthorizeRequest
  from: string
}

function Authorize({ check, request, from }: AuthorizeProps) {
  const { session, call } = useSession()
  const [error, setError] = useState<string | null>(null)
  const cancelled = useRef(false)
  const started = useRef(false)
  const cancel = () => {
    cancelled.current = true
    leaveTo(check.denyUrl, request)
  }

  useEffect(() => {
    if (!session || started.current) return
    started.current = true
    approveAuthorize(call, request)
      .then((target) => {
        if (cancelled.current) return
        if (!leaveTo(target, request)) setError('The sign-in could not be completed.')
      })
      .catch((reason: unknown) => setError(errorMessage(reason)))
  }, [session, call, request])

  if (!session) {
    return (
      <AuthLayout>
        <PageTitle>Sign in to continue</PageTitle>
        <Text variant="muted">Sign in with zid to continue to {check.clientName}.</Text>
        <div className="stack">
          <ButtonLink to="/signin" state={{ from }} block>
            Sign in
          </ButtonLink>
          <Button variant="secondary" block onClick={cancel}>
            Cancel
          </Button>
        </div>
      </AuthLayout>
    )
  }
  return (
    <AuthLayout>
      <PageTitle>Continue to {check.clientName}</PageTitle>
      {error ? <Alert kind="error">{error}</Alert> : <Loading label={`Signing you in to ${check.clientName}…`} />}
      <Button variant="secondary" block onClick={cancel}>
        Cancel
      </Button>
    </AuthLayout>
  )
}

interface ProblemProps {
  message: string
  returnUrl: string | null
  request: AuthorizeRequest | null
}

function Problem({ message, returnUrl, request }: ProblemProps) {
  const canReturn = returnUrl !== null && request !== null && isRedirectFor(returnUrl, request)
  return (
    <AuthLayout>
      <PageTitle>This sign-in request cannot be completed</PageTitle>
      <Alert kind="error">{message}</Alert>
      {canReturn && request ? (
        <Button variant="secondary" block onClick={() => leaveTo(returnUrl, request)}>
          Return to the app
        </Button>
      ) : (
        <ButtonLink to="/" variant="secondary" block>
          Go to zid
        </ButtonLink>
      )}
    </AuthLayout>
  )
}

/** Leave zauth for `target` only if it is the request's own redirect URI. */
function leaveTo(target: string, request: AuthorizeRequest): boolean {
  if (!isRedirectFor(target, request)) return false
  window.location.replace(target)
  return true
}
