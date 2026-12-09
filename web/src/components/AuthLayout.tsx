import type { ReactNode } from 'react'
import { Link } from 'react-router-dom'
import { SiteLinks } from './SiteLinks'
import { LogoMark, Wordmark } from './Wordmark'

/**
 * The signed-out shell, after machina-2's login: one centred card with the
 * wordmark on top, the page's step pushed to the bottom and a footnote row,
 * beside a decorative panel that hides on narrow screens. No top bar.
 */
export function AuthLayout({ children }: { children: ReactNode }) {
  return (
    <div className="auth">
      <main className="auth-card">
        <div className="auth-pane">
          <Link to="/" className="brand auth-home" aria-label="zid home">
            <Wordmark />
          </Link>
          <div className="auth-body">{children}</div>
          <div className="auth-foot">
            <span>zid by zero.tech</span>
            <SiteLinks />
          </div>
        </div>
        <AuthArt />
      </main>
    </div>
  )
}

/** Decorative art: a line grid, an accent glow and the mark, drawn in CSS and SVG (the CSP allows no inline styles). */
function AuthArt() {
  return (
    <div className="auth-art" aria-hidden="true">
      <div className="auth-art-grid" />
      <div className="auth-art-glow" />
      <LogoMark className="auth-art-mark" />
      <p className="auth-art-caption">
        <span>zid</span>
        <span>one identity for zero.tech apps</span>
      </p>
    </div>
  )
}
