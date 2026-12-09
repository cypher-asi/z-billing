import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { App } from './App'
import { warmUpCrypto } from './crypto/zid'
import './styles.css'

const root = document.getElementById('root')
if (root) {
  createRoot(root).render(
    <StrictMode>
      <App />
    </StrictMode>,
  )
}
// Load the WebAssembly crypto module in the background so it is ready when
// the user creates keys or signs in.
warmUpCrypto()
