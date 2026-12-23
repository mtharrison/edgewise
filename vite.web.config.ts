import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import { resolve } from 'node:path'

export default defineConfig({
  root: resolve(__dirname, 'src/web'),
  base: './',
  plugins: [react()],
  resolve: {
    alias: {
      '@edgewise-wasm': resolve(__dirname, 'src/web/wasm/logic_wasm.js')
    }
  },
  build: {
    outDir: resolve(__dirname, 'site/viewer'),
    emptyOutDir: true,
    target: 'es2022'
  },
  server: {
    fs: {
      allow: [resolve(__dirname)]
    }
  }
})
