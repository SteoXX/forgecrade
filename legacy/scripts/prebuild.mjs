// Commands which compile before opening a persistent fixture share the CLI checks.
import { EngineError, inspectEngine, probeLoopback, probeSandbox, report } from './engine.mjs'

try {
  const live = process.argv[2] === '--t3'
  if (process.argv.length !== (live ? 3 : 2))
    throw new EngineError('Uso: node scripts/prebuild.mjs [--t3]')
  inspectEngine(live)
  if (live) {
    await probeLoopback()
    probeSandbox()
  }
} catch (error) {
  report(error)
}
