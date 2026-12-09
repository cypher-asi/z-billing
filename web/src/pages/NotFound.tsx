import { Text } from '@cypher-asi/zui'
import { ButtonLink } from '@/components/ButtonLink'
import { Layout } from '@/components/Layout'
import { PageTitle } from '@/components/PageTitle'

export function NotFound() {
  return (
    <Layout narrow>
      <PageTitle>Page not found</PageTitle>
      <Text variant="muted">There is nothing at this address.</Text>
      <ButtonLink to="/" variant="secondary">
        Go home
      </ButtonLink>
    </Layout>
  )
}
