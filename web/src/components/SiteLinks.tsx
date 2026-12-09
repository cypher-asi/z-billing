import { Link } from 'react-router-dom'
import { CommitLink } from './CommitLink'

/** The footer's links: service status and the build's commit. */
export function SiteLinks() {
  return (
    <span className="footer-links">
      <Link to="/status">Service status</Link>
      <CommitLink />
    </span>
  )
}
