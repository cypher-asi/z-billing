import type { ReactNode } from 'react'
import { Link, NavLink, useNavigate } from 'react-router-dom'
import { useSession } from '@/session/useSession'
import { CommitLink } from './CommitLink'
import { VerifyEmailBanner } from './VerifyEmailBanner'

interface LayoutProps {
  narrow?: boolean
  children: ReactNode
}

export function Layout({ narrow, children }: LayoutProps) {
  const { session, signOut } = useSession()
  const navigate = useNavigate()

  const onSignOut = async () => {
    await signOut()
    navigate('/signin')
  }

  return (
    <div className="app">
      <header className="header">
        <div className="header-inner">
          <Link to="/" className="brand" aria-label="zid home">
            z<span>id</span>
          </Link>
          <nav className="nav" aria-label="Main">
            {session ? (
              <>
                <NavLink to="/account" end>
                  Account
                </NavLink>
                <NavLink to="/account/devices">Devices</NavLink>
                <NavLink to="/account/namespaces">Namespaces</NavLink>
                <button type="button" className="btn btn-link" onClick={onSignOut}>
                  Sign out
                </button>
              </>
            ) : (
              <>
                <NavLink to="/signin">Sign in</NavLink>
                <NavLink to="/signup">Create account</NavLink>
              </>
            )}
          </nav>
        </div>
      </header>
      <main className={narrow ? 'main narrow' : 'main'}>
        {session && <VerifyEmailBanner />}
        {children}
      </main>
      <footer className="footer">
        <div className="footer-inner">
          <span>zid by zero.tech</span>
          <span className="footer-links">
            <Link to="/status">Service status</Link>
            <CommitLink />
          </span>
        </div>
      </footer>
    </div>
  )
}
