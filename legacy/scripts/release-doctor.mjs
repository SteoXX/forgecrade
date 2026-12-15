// Run from a fresh release tree, before installing workspace dependencies.
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  inspectEngine,
  probeSandbox,
  probeLoopback,
  report,
  EngineError,
  browserPath,
  checkBinaries,
} from './engine.mjs'

process.umask(0o077)
let root
try {
  if (process.argv.length > 3 || (process.argv[2] && process.argv[2] !== '--binaries'))
    throw new EngineError('Uso: node scripts/release-doctor.mjs [--binaries]')
  console.log('OK ' + inspectEngine() + ' · filesystem locale')
  probeSandbox()
  console.log('OK Bubblewrap + prlimit + node:test · sola lettura e rete isolata')
  root = mkdtempSync(join(tmpdir(), 'forgecrade-doctor-'))
} catch (error) {
  report(error)
  process.exit(1)
}
const env = {
  HOME: root,
  PATH: '/usr/bin:/bin',
  GIT_CONFIG_GLOBAL: '/dev/null',
  GIT_CONFIG_NOSYSTEM: '1',
  LANG: 'C.UTF-8',
}
function run(file, args, extra = {}, cwd = root) {
  return execFileSync(file, args, {
    cwd,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    timeout: 8000,
    env: { ...env, ...extra },
  }).trim()
}
async function check(name, probe) {
  try {
    if (await probe()) {
      console.log('OK ' + name)
      return
    }
  } catch {
    // Keep host details and subprocess diagnostics private.
  }
  console.error('FAIL ' + name)
  process.exitCode = 1
}
try {
  if (process.argv[2] === '--binaries')
    await check('T3, Codex e codex-code-mode-host · ELF nativi, sola ispezione', () =>
      checkBinaries(
        process.env.FORGECRADE_T3_BINARY,
        process.env.FORGECRADE_CODEX_BINARY,
        process.arch,
      ),
    )
  await check(
    'Node 22.22.1 (CLI + runner)',
    () => process.version === 'v22.22.1' && run('/usr/bin/node', ['-v']) === process.version,
  )
  await check(
    'pnpm 11.25.0',
    () =>
      run(
        'pnpm',
        ['--version'],
        {
          PATH: process.env.PATH,
          HOME: process.env.HOME,
          COREPACK_ENABLE_NETWORK: '0',
          npm_config_offline: 'true',
        },
        process.cwd(),
      ) === '11.25.0',
  )
  await check('node:sqlite', async () => {
    const { DatabaseSync } = await import('node:sqlite')
    const db = new DatabaseSync(':memory:')
    try {
      return db.prepare('select 1 as n').get().n === 1
    } finally {
      db.close()
    }
  })
  await check('Git SHA-1 + merge-tree --write-tree', () => {
    const git = (...args) => run('/usr/bin/git', args)
    git('init', '-q', '--template=', '--object-format=sha1', '-b', 'main')
    git(
      '-c',
      'user.name=Fixture',
      '-c',
      'user.email=fixture@example.invalid',
      'commit',
      '--allow-empty',
      '-qm',
      'probe',
    )
    return git('merge-tree', '--write-tree', 'HEAD', 'HEAD') === git('rev-parse', 'HEAD^{tree}')
  })
  await check('flock', () => run('/usr/bin/flock', ['-n', 'probe.lock', '/usr/bin/true']) === '')
  await check('Python 3', () => run('/usr/bin/python3', ['--version']).startsWith('Python 3.'))
  await check(browserPath() + ' · browser Linux', () =>
    /^(Google Chrome|Chromium) /.test(run(browserPath(), ['--version'])),
  )
  await check('127.0.0.1:4317', probeLoopback)
} finally {
  rmSync(root, { recursive: true, force: true })
}
