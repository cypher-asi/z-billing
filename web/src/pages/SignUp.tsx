import { useState } from 'react'
import { Link, Navigate } from 'react-router-dom'
import { Heading, Text } from '@cypher-asi/zui'
import { Layout } from '@/components/Layout'
import { OAuthButtons } from '@/components/OAuthButtons'
import { PageTitle } from '@/components/PageTitle'
import { useSession } from '@/session/useSession'
import { EmailSignUp } from './EmailSignUp'
import { SelfCustodySignUp } from './SelfCustodySignUp'
import { WalletSignUp } from './WalletSignUp'

type Choice = 'choose' | 'email' | 'self' | 'wallet'

export function SignUp() {
  const { session } = useSession()
  const [choice, setChoice] = useState<Choice>('choose')
  if (session && choice === 'choose') return <Navigate to="/account" replace />

  return (
    <Layout narrow={choice !== 'choose'}>
      {choice === 'email' && <EmailSignUp onBack={() => setChoice('choose')} />}
      {choice === 'self' && <SelfCustodySignUp onBack={() => setChoice('choose')} />}
      {choice === 'wallet' && <WalletSignUp onBack={() => setChoice('choose')} />}
      {choice === 'choose' && (
        <>
          <PageTitle>Create your zid account</PageTitle>
          <Text variant="muted">Choose who holds your account keys. You can add more ways to sign in later.</Text>
          <div className="choices">
            <button type="button" className="choice" onClick={() => setChoice('self')}>
              <Heading level={3}>Keep the keys myself</Heading>
              <p>
                Your keys are created in this browser and never leave it. You save recovery phrases; nobody, including
                zid, can access or reset your account.
              </p>
            </button>
            <button type="button" className="choice" onClick={() => setChoice('email')}>
              <Heading level={3}>Email and password</Heading>
              <p>zid manages your keys. Simple to start; sign in anywhere with your email and password.</p>
            </button>
            <button type="button" className="choice" onClick={() => setChoice('wallet')}>
              <Heading level={3}>Ethereum wallet</Heading>
              <p>zid manages your keys; you sign in by signing a message with your browser wallet.</p>
            </button>
          </div>
          <section className="divided" aria-labelledby="oauth-title">
            <Text as="h2" id="oauth-title" variant="muted" size="sm" weight="medium">
              Or sign up with an account you already have
            </Text>
            <OAuthButtons purpose="signin" />
          </section>
          <Text variant="muted" size="sm">
            Already have an account? <Link to="/signin">Sign in</Link>
          </Text>
        </>
      )}
    </Layout>
  )
}
