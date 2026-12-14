import { browserPath } from './scripts/engine.mjs'
import { defineConfig } from '@playwright/test'

export default defineConfig({
  testDir: 'tests',
  timeout: 35000,
  workers: 2,
  use: {
    baseURL: 'http://127.0.0.1:4173',
    ...(process.arch === 'arm64' && !process.env.PW_CHANNEL
      ? { launchOptions: { executablePath: browserPath() } }
      : { channel: process.env.PW_CHANNEL ?? 'chrome' }),
    locale: 'it-IT',
    serviceWorkers: 'block',
  },
  webServer: [
    {
      command: 'pnpm exec vite preview --host 127.0.0.1 --port 4173 --strictPort',
      url: 'http://127.0.0.1:4173',
      reuseExistingServer: false,
    },
    {
      command: 'node apps/local/dist/cli.js preview',
      url: 'http://127.0.0.1:4174/',
      reuseExistingServer: false,
      gracefulShutdown: { signal: 'SIGTERM', timeout: 4000 },
    },
    {
      command: 'node apps/local/dist/cli.js preview-mobile',
      url: 'http://127.0.0.1:4175/',
      reuseExistingServer: false,
      gracefulShutdown: { signal: 'SIGTERM', timeout: 4000 },
    },
  ],
  projects: [
    { name: 'desktop', use: { viewport: { width: 1440, height: 900 } } },
    {
      name: 'mobile',
      use: {
        viewport: { width: 390, height: 844 },
        isMobile: true,
        hasTouch: true,
        deviceScaleFactor: 1,
        reducedMotion: 'reduce',
      },
    },
  ],
})
