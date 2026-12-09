import type { ReactNode } from 'react'
import { Link, NavLink, useNavigate } from 'react-router-dom'
import { Button as ZuiButton, Topbar } from '@cypher-asi/zui'
import { useSession } from '@/session/useSession'
import { Button } from './Button'
import { CommitLink } from './CommitLink'
import { VerifyEmailBanner } from './VerifyEmailBanner'

interface LayoutProps {
  narrow?: boolean
  children: ReactNode
}

/** A main-menu link, drawn as a ZUI ghost Button that is selected on its page. */
function NavItem({ to, end, children }: { to: string; end?: boolean; children: ReactNode }) {
  return (
    <NavLink to={to} end={end} className="button-link">
      {({ isActive }) => (
        <ZuiButton as="span" variant="ghost" size="sm" className="button-compact" selected={isActive} dimUnselected={false}>
          {children}
        </ZuiButton>
      )}
    </NavLink>
  )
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
      <Topbar
        className="app-header"
        title={
          <Link to="/" className="brand" aria-label="zid home">
            z<span>id</span>
          </Link>
        }
        actions={
          <nav className="nav" aria-label="Main">
            {session ? (
              <>
                <NavItem to="/account" end>
                  Account
                </NavItem>
                <NavItem to="/account/devices">Devices</NavItem>
                <NavItem to="/account/namespaces">Namespaces</NavItem>
                <Button variant="secondary" size="sm" onClick={onSignOut}>
                  Sign out
                </Button>
              </>
            ) : (
              <>
                <NavItem to="/signin">Sign in</NavItem>
                <NavItem to="/signup">Create account</NavItem>
              </>
            )}
          </nav>
        }
      />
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
