import { Link } from 'react-router-dom'
import { Layout } from '@/components/Layout'

export function NotFound() {
  return (
    <Layout narrow>
      <h1>Page not found</h1>
      <p className="muted">There is nothing at this address.</p>
      <Link to="/" className="btn btn-secondary">
        Go home
      </Link>
    </Layout>
  )
}
