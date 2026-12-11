import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { ThemeProvider } from '@cypher-asi/zui'
// Inter is the site's one typeface (styles.css points ZUI's monospace token
// at it too). ZUI names it but does not load it; it is bundled here because
// the CSP allows fonts only from 'self'.
import '@fontsource/inter/400.css'
import '@fontsource/inter/500.css'
import '@fontsource/inter/600.css'
import '@fontsource/inter/700.css'
import '@cypher-asi/zui/styles'
import { App } from './App'
import { warmUpCrypto } from './crypto/zid'
import './styles.css'
import './auth.css'
import './account.css'

const root = document.getElementById('root')
if (root) {
  createRoot(root).render(
    <StrictMode>
      {/* No disableTransitionOnChange: it injects a <style> tag, which the CSP (style-src 'self') refuses. */}
      <ThemeProvider defaultTheme="dark" defaultAccent="cyan" storageKey="zid-theme">
        <App />
      </ThemeProvider>
    </StrictMode>,
  )
}
// Load the WebAssembly crypto module in the background so it is ready when
// the user creates keys or signs in.
warmUpCrypto()
