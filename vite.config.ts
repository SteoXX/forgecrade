import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'

export default defineConfig({
  plugins: [react(), tailwindcss()],
  build: { license: { fileName: 'licenses/bundle.json' } },
  server: {
    host: '127.0.0.1',
    fs: {
      deny: [
        '.env',
        '.env.*',
        '**/.git/**',
        '**/*.pem',
        '**/*.crt',
        '**/docs/**',
        '**/.forgecrade/**',
        '**/*.sqlite*',
        '**/apps/local/**',
        '**/m0/**',
        '**/.agents/**',
        '**/AGENTS.md',
      ],
    },
  },
})
