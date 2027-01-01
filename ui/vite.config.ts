import { defineConfig } from 'vite'

const target = 'http://127.0.0.1:8740'

export default defineConfig({
  build: { assetsInlineLimit: 0 },
  server: { proxy: { '/api': target, '/v1': target } },
})
