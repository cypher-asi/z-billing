import { useState } from 'react'
import { Link, Navigate } from 'react-router-dom'
import { Layout } from '@/components/Layout'
import { useSession } from '@/session/useSession'
import { EmailSignUp } from './EmailSignUp'
import { SelfCustodySignUp } from './SelfCustodySignUp'

type Choice = 'choose' | 'email' | 'self'

export function SignUp() {
  const { session } = useSession()
  const [choice, setChoice] = useState<Choice>('choose')
  if (session && choice === 'choose') return <Navigate to="/account" replace />

  return (
    <Layout narrow={choice !== 'choose'}>
      {choice === 'email' && <EmailSignUp onBack={() => setChoice('choose')} />}
      {choice === 'self' && <SelfCustodySignUp onBack={() => setChoice('choose')} />}
      {choice === 'choose' && (
        <>
          <h1>Create your zid account</h1>
          <p className="muted">Choose who holds your account keys. You can add more ways to sign in later.</p>
          <div className="choices">
            <button type="button" className="choice" onClick={() => setChoice('self')}>
              <h3>Keep the keys myself</h3>
              <p>
                Your keys are created in this browser and never leave it. You save recovery phrases; nobody, including
                zid, can access or reset your account.
              </p>
            </button>
            <button type="button" className="choice" onClick={() => setChoice('email')}>
              <h3>Email and password</h3>
              <p>zid manages your keys. Simple to start; sign in anywhere with your email and password.</p>
            </button>
          </div>
          <p className="muted small">
            Already have an account? <Link to="/signin">Sign in</Link>
          </p>
        </>
      )}
    </Layout>
  )
}
