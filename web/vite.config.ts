import { execFileSync } from 'node:child_process'
import { fileURLToPath, URL } from 'node:url'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vitest/config'
import { resolveBuildCommit } from './src/lib/commit'

// A failing or missing git (no .git in Vercel and Docker builds) is expected:
// resolveBuildCommit falls back to CI variables, then to a "dev" build.
function git(args: readonly string[]): string | null {
  try {
    return execFileSync('git', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], timeout: 5000 }).trim()
  } catch {
    return null
  }
}

const buildCommit = resolveBuildCommit(process.env, git)

// In production zid-server serves dist/ itself (WEB_APP_DIR), on the same
// origin as the API. In development, Vite proxies the API to a local
// zid-server (ZID_SERVER, default http://127.0.0.1:9999).
const apiTarget = process.env.ZID_SERVER ?? 'http://127.0.0.1:9999'
const apiPaths = ['/v1', '/health', '/ready', '/.well-known']

export default defineConfig({
  plugins: [react()],
  define: { __BUILD_COMMIT__: JSON.stringify(buildCommit) },
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  worker: { format: 'es' },
  build: {
    target: 'es2022',
    // Never inline fonts as data: URIs: the CSP (font-src 'self') refuses them.
    assetsInlineLimit: (file) => (/\.(woff2?|ttf|otf)$/.test(file) ? false : undefined),
    sourcemap: false,
  },
  server: {
    proxy: Object.fromEntries(apiPaths.map((path) => [path, { target: apiTarget }])),
  },
  test: {
    environment: 'node',
    include: ['src/**/*.test.ts'],
  },
})
