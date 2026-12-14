// Single in-engine entry point. Keep the same process, signals and IPC on restart.
import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { app, EngineError, inspectEngine, probeSandbox, probeLoopback, report } from './engine.mjs'

try {
  process.umask(0o077)
  const args = process.argv.slice(2)
  if (args.length > 1 || (args.length === 1 && args[0] !== '--build'))
    throw new EngineError('Uso: node scripts/desktop.mjs [--build]. Solo profilo locale.')
  process.chdir(app)
  const label = inspectEngine()
  if (args.length) {
    await probeLoopback()
    probeSandbox()
    try {
      execFileSync('pnpm', ['build'], {
        env: {
          PATH: process.env.PATH,
          HOME: process.env.HOME,
          LANG: 'C.UTF-8',
          COREPACK_ENABLE_NETWORK: '0',
          npm_config_offline: 'true',
        },
        stdio: 'inherit',
      })
    } catch {
      throw new EngineError(
        'Build non riuscita. Controlla pnpm e le dipendenze locali del lockfile.',
      )
    }
  }
  for (const entry of ['dist/index.html', 'apps/local/dist/cli.js', 'apps/local/node_modules'])
    if (!existsSync(join(app, entry)))
      throw new EngineError('Build assente. Esegui la procedura offline in docs/M12.md.')
  console.log('Motore ' + label + ' · browser nello stesso Linux')
  process.argv.splice(2, args.length, 'serve')
  await import('../apps/local/dist/cli.js')
} catch (error) {
  report(error)
}
