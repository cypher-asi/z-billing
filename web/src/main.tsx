import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { ThemeProvider } from '@cypher-asi/zui'
// ZUI names Inter and JetBrains Mono in its type tokens but does not load
// them; they are bundled here because the CSP allows fonts only from 'self'.
import '@fontsource/inter/400.css'
import '@fontsource/inter/500.css'
import '@fontsource/inter/600.css'
import '@fontsource/inter/700.css'
import '@fontsource/jetbrains-mono/400.css'
import '@fontsource/jetbrains-mono/500.css'
import '@cypher-asi/zui/styles'
import { App } from './App'
import { warmUpCrypto } from './crypto/zid'
import './styles.css'
import './auth.css'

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
