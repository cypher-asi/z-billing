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
 * unconfigured, so the app offers only Google. Tests mock only what needs
 * the real provider: its consent page and the code exchange.
 *
 * Email is the server's dev `log` provider: each email, link included, goes
 * to the server log, which is written to SERVER_LOG for the tests to read
 * verification and reset links from (and echoed on stderr).
 */
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { defineConfig, devices } from '@playwright/test'

const PORT = Number(process.env.E2E_PORT ?? 9787)
export const BASE_URL = `http://127.0.0.1:${PORT}`
/** Header the test server reads the client IP from (per-test rate limits). */
export const CLIENT_IP_HEADER = 'x-e2e-client-ip'

/**
 * Server log file. Set once by the runner's process; workers inherit it
 * (this file is loaded again in each worker).
 */
export const SERVER_LOG = (process.env.ZID_E2E_SERVER_LOG ??= join(
  mkdtempSync(join(tmpdir(), 'zid-e2e-log-')),
  'zid-server.log',
))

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
    command: `"${serverBin}" 2>&1 | tee "${SERVER_LOG}" >&2`,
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
      EMAIL_PROVIDER: 'log',
      APP_BASE_URL: BASE_URL,
      NO_COLOR: '1',
      RUST_LOG: 'zid_server=warn,zid_server::email=info',
    },
  },
})
