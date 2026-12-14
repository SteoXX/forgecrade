// Run from a fresh release tree, before installing workspace dependencies.
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

process.umask(0o077)
const root = mkdtempSync(join(tmpdir(), 'forgecrade-doctor-'))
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
  await check('Linux x64', () => process.platform === 'linux' && process.arch === 'x64')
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
  await check('Chrome', () =>
    run('/usr/bin/google-chrome', ['--version']).startsWith('Google Chrome '),
  )
  await check(
    '127.0.0.1:4317',
    () =>
      new Promise((resolve) => {
        const probe = createServer()
        probe.once('error', () => resolve(false))
        probe.listen(4317, '127.0.0.1', () => probe.close(() => resolve(true)))
      }),
  )
  await check('Bubblewrap + prlimit + node:test', () => {
    writeFileSync(join(root, 'probe.mjs'), "import test from 'node:test'; test('probe', () => {})")
    const report = run('/usr/bin/bwrap', [
      '--die-with-parent',
      '--unshare-all',
      '--new-session',
      '--clearenv',
      '--ro-bind',
      '/usr',
      '/usr',
      '--symlink',
      'usr/bin',
      '/bin',
      '--symlink',
      'usr/lib',
      '/lib',
      '--symlink',
      'usr/lib64',
      '/lib64',
      '--dev',
      '/dev',
      '--proc',
      '/proc',
      '--ro-bind',
      join(root, 'probe.mjs'),
      '/probe.mjs',
      '/usr/bin/prlimit',
      '--cpu=4',
      '--as=2147483648',
      '--nproc=1024',
      '--',
      '/usr/bin/node',
      '--test',
      '/probe.mjs',
    ])
    return /^# pass 1$/m.test(report)
  })
} finally {
  rmSync(root, { recursive: true, force: true })
}
