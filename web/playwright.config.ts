/**
 * End-to-end tests: Chromium against a local zid-server serving the built
 * app (web/dist), like production (same origin, strict CSP).
 *
 * Needs: `npm run build` (with the WebAssembly module, `npm run wasm`), a
 * zid-server build with RocksDB (`cargo build -p zid-server`) and Chromium
 * (`npx playwright install chromium`). Then: `npm run e2e`.
 *
 * The server gets dummy Google client credentials so OAuth flows start for
 * real (state and PKCE verifier from the server); X and Epic Games stay
 * unconfigured. Tests mock only what needs the real provider: its consent
 * page and the code exchange.
 */
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { defineConfig, devices } from '@playwright/test'

const PORT = Number(process.env.E2E_PORT ?? 9787)
export const BASE_URL = `http://127.0.0.1:${PORT}`
/** Header the test server reads the client IP from (per-test rate limits). */
export const CLIENT_IP_HEADER = 'x-e2e-client-ip'

const root = resolve(import.meta.dirname, '..')
const serverBin = process.env.ZID_SERVER_BIN ?? join(root, 'target', 'debug', 'zid-server')

export default defineConfig({
  testDir: './e2e',
  fullyParallel: false,
  workers: 1,
  forbidOnly: Boolean(process.env.CI),
  reporter: 'list',
  timeout: 60_000,
  use: { baseURL: BASE_URL, trace: 'retain-on-failure' },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
  webServer: {
    command: serverBin,
    url: `${BASE_URL}/health`,
    reuseExistingServer: false,
    timeout: 60_000,
    stdout: 'ignore',
    stderr: 'pipe',
    env: {
      RUN_MODE: 'dev',
      BIND_ADDRESS: `127.0.0.1:${PORT}`,
      DATABASE_PATH: mkdtempSync(join(tmpdir(), 'zid-e2e-')),
      WEB_APP_DIR: join(import.meta.dirname, 'dist'),
      CLIENT_IP_HEADER,
      WALLET_AUTH_DOMAIN: `127.0.0.1:${PORT}`,
      WALLET_AUTH_URI: BASE_URL,
      OAUTH_GOOGLE_CLIENT_ID: 'e2e-client-id',
      OAUTH_GOOGLE_CLIENT_SECRET: 'e2e-client-secret',
      OAUTH_GOOGLE_REDIRECT_URI: `${BASE_URL}/oauth/google/callback`,
      RUST_LOG: 'zid_server=warn',
    },
  },
})
