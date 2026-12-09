import { BrowserRouter, Route, Routes } from 'react-router-dom'
import { RequireSession } from '@/components/RequireSession'
import { Account } from '@/pages/Account'
import { Devices } from '@/pages/Devices'
import { Join } from '@/pages/Join'
import { NamespaceDetail } from '@/pages/NamespaceDetail'
import { Namespaces } from '@/pages/Namespaces'
import { NotFound } from '@/pages/NotFound'
import { OAuthCallback } from '@/pages/OAuthCallback'
import { Recover } from '@/pages/Recover'
import { SignIn } from '@/pages/SignIn'
import { SignUp } from '@/pages/SignUp'
import { Status } from '@/pages/Status'
import { Welcome } from '@/pages/Welcome'
import { SessionProvider } from '@/session/SessionContext'

export function App() {
  return (
    <SessionProvider>
      <BrowserRouter>
        <Routes>
          <Route path="/" element={<Welcome />} />
          <Route path="/signin" element={<SignIn />} />
          <Route path="/signup" element={<SignUp />} />
          <Route path="/recover" element={<Recover />} />
          <Route path="/join" element={<Join />} />
          <Route path="/status" element={<Status />} />
          <Route path="/oauth/:provider/callback" element={<OAuthCallback />} />
          <Route
            path="/account"
            element={
              <RequireSession>
                <Account />
              </RequireSession>
            }
          />
          <Route
            path="/account/devices"
            element={
              <RequireSession>
                <Devices />
              </RequireSession>
            }
          />
          <Route
            path="/account/namespaces"
            element={
              <RequireSession>
                <Namespaces />
              </RequireSession>
            }
          />
          <Route
            path="/account/namespaces/:namespaceId"
            element={
              <RequireSession>
                <NamespaceDetail />
              </RequireSession>
            }
          />
          <Route path="*" element={<NotFound />} />
        </Routes>
      </BrowserRouter>
    </SessionProvider>
  )
}
