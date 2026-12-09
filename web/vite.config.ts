import { fileURLToPath, URL } from 'node:url'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vitest/config'

// In production zid-server serves dist/ itself (WEB_APP_DIR), on the same
// origin as the API. In development, Vite proxies the API to a local
// zid-server (ZID_SERVER, default http://127.0.0.1:9999).
const apiTarget = process.env.ZID_SERVER ?? 'http://127.0.0.1:9999'
const apiPaths = ['/v1', '/health', '/ready', '/.well-known']

export default defineConfig({
  plugins: [react()],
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
