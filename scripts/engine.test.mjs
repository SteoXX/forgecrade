import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { createServer } from 'node:net'
import { once } from 'node:events'
import {
  readdirSync,
  readFileSync,
  lstatSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import {
  app,
  browserPath,
  checkManaged,
  checkBinaries,
  checkMounts,
  detect,
  probeSandbox,
} from './engine.mjs'

const x64 = { platform: 'linux', arch: 'x64', cpu: 'x86_64', kernel: '6.8.0-generic' }
const arm = { ...x64, arch: 'arm64', cpu: 'aarch64' }
const standard = '6.6.87.2-microsoft-standard-WSL2'
test('Linux matrix distinguishes an engine from a confirmed desktop host', () => {
  assert.equal(detect(x64), 'Linux x64')
  assert.match(detect(arm), /arm64 · da qualificare/)
  assert.match(detect({ ...x64, kernel: standard }), /WSL2.*da qualificare/)
  assert.match(detect({ ...x64, kernel: standard, wsl: true }), /WSL2/)
  assert.equal(browserPath('arm64'), '/usr/bin/chromium')
  assert.equal(browserPath('x64'), '/usr/bin/google-chrome')
})
test('native desktop OS, WSL1, unknown WSL, mismatched Node and unsupported CPUs stop', () => {
  assert.throws(() => detect({ ...x64, platform: 'win32' }), /WSL2/)
  assert.throws(() => detect({ ...arm, platform: 'darwin' }), /Virtualization/)
  assert.throws(() => detect({ ...x64, platform: 'freebsd' }), /Linux/)
  for (const host of [
    { ...x64, kernel: '4.4.0-Microsoft' },
    { ...x64, wsl: true },
    { ...arm, kernel: standard },
  ]) {
    assert.throws(() => detect(host), /WSL2 x64/)
  }
  for (const host of [
    { ...arm, arch: 'x64' },
    { ...x64, cpu: 'aarch64' },
    { ...x64, cpu: 'i686', arch: 'ia32' },
  ])
    assert.throws(() => detect(host), /CPU/)
})

const mount = (path, type) => '80 45 8:3 / ' + path + ' rw - ' + type + ' disk rw\n'
const base = mount('/', 'ext4') + mount('/tmp', 'tmpfs')
test('project, state, application and scratch must stay on local Linux filesystems', () => {
  const inspect = (mounts) =>
    checkMounts(base + mounts, ['/home/app', '/data/toy projects'], '/tmp')
  inspect(mount('/mnt/c', '9p') + mount('/data', 'xfs') + mount('/home', 'btrfs'))
  for (const extra of [
    mount('/home', 'virtiofs'),
    mount('/home/app/.forgecrade', '9p'),
    mount('/home/app/.forgecrade/projects/local', 'ext4'),
    mount('/data/toy\\040projects', 'drvfs'),
    mount('/data', 'nfs'),
    mount('/usr/share/guest', 'virtiofs'),
    mount('/tmp', '9p'),
    'invalid',
  ])
    assert.throws(() => inspect(extra), /Linux locali/)
  assert.throws(
    () => checkMounts(mount('/', 'ext4') + mount('/shared', '9p'), ['/home/app'], '/shared/tmp'),
    /Linux locali/,
  )
})
test('a missing or inconclusive sandbox never selects an unsandboxed runner', () => {
  for (const execute of [
    () => {
      throw new Error('unavailable')
    },
    () => '',
    () => 'unknown',
  ]) {
    assert.throws(() => probeSandbox(execute), /Bubblewrap/)
  }
})

function scratch(t) {
  const dir = mkdtempSync(join(tmpdir(), 'forgecrade-engine-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  return dir
}
test('optional package inspection reads machine headers only and requires the matching helper', (t) => {
  const dir = scratch(t)
  const t3 = join(dir, 't3'),
    codex = join(dir, 'codex'),
    helper = join(dir, 'codex-code-mode-host')
  const binary = (file, arch) => {
    const header = Buffer.alloc(64)
    header.write('7f454c460201', 'hex')
    header.writeUInt16LE(3, 16)
    header.writeUInt16LE(arch, 18)
    writeFileSync(file, header, { mode: 0o700 })
  }
  binary(t3, 183)
  binary(codex, 183)
  assert.equal(checkBinaries(t3, codex, 'arm64'), false)
  binary(helper, 62)
  assert.equal(checkBinaries(t3, codex, 'arm64'), false)
  binary(helper, 183)
  assert.equal(checkBinaries(t3, codex, 'arm64'), true)
  assert.equal(checkBinaries(t3, codex, 'x64'), false)
  binary(t3, 62)
  binary(codex, 62)
  binary(helper, 62)
  assert.equal(checkBinaries(t3, codex, 'x64'), true)
})
test('launcher rejects unexpected options and incomplete copies before opening any state', (t) => {
  const dir = scratch(t)
  mkdirSync(join(dir, 'scripts'))
  for (const file of ['engine.mjs', 'desktop.mjs'])
    copyFileSync(join(app, 'scripts', file), join(dir, 'scripts', file))
  const launch = (args, env = {}) =>
    spawnSync(process.execPath, ['scripts/desktop.mjs', ...args], {
      cwd: dir,
      env: { PATH: '/usr/bin:/bin', ...env },
      encoding: 'utf8',
      timeout: 8000,
    })
  for (const [result, reason] of [
    [launch(['serve-t3']), /Solo profilo locale/],
    [launch([], { FORGECRADE_PROJECT_ROOT: 'missing' }), /Linux locali/],
    [launch([]), /Build assente|Linux locali|WSL2/],
  ]) {
    assert.equal(result.status, 1)
    assert.match(result.stderr, reason)
    assert.ok(!result.stderr.includes(dir))
    assert.equal(existsSync(join(dir, '.forgecrade')), false)
  }
})

function inventory(root) {
  return readdirSync(root, { recursive: true, encoding: 'utf8' })
    .sort()
    .map((name) => {
      const path = join(root, name)
      const stat = lstatSync(path, { bigint: true })
      return [
        name,
        stat.ino,
        stat.mtimeNs,
        stat.isDirectory() ? null : createHash('sha256').update(readFileSync(path)).digest('hex'),
      ]
    })
}

test('existing private directories and peer receipts pass without creating or changing files', (t) => {
  const dir = scratch(t)
  for (const live of [false, true]) {
    const area = join(dir, live ? '.forgecrade/t3-plan' : '.forgecrade')
    for (const name of [
      'peer',
      'invoice/repo',
      'toy/state/worktrees/repo',
      'projects',
      'workflows/sample/t3-receipts',
      'checks',
      'snapshots',
      'restored',
    ]) {
      mkdirSync(join(area, name), { recursive: true })
    }
    writeFileSync(join(area, 'peer', 'fixture.json'), '{}')
    const before = inventory(dir)
    checkManaged(dir, live)
    assert.deepEqual(inventory(dir), before)
  }
})

test('managed names require directories and peer receipts require regular files', (t) => {
  for (const live of [false, true]) {
    for (const name of [
      'peer',
      'invoice',
      'invoice/repo',
      'toy',
      'toy/state/worktrees',
      'workflows',
      'checks',
      'projects',
      'snapshots',
      'restored',
      ...(live ? ['minutes', 't3-home', 't3-runtime', 'codex-data', 'intervals'] : []),
    ]) {
      const dir = scratch(t)
      const area = join(dir, live ? '.forgecrade/t3-plan' : '.forgecrade')
      mkdirSync(join(area, name, '..'), { recursive: true })
      writeFileSync(join(area, name), 'fixture')
      const before = inventory(dir)
      assert.throws(() => checkManaged(dir, live), /Linux locali/)
      assert.deepEqual(inventory(dir), before)
    }
  }
  const dir = scratch(t)
  mkdirSync(join(dir, '.forgecrade/peer/fixture.json'), { recursive: true })
  assert.throws(() => checkManaged(dir), /Linux locali/)
  const other = scratch(t)
  mkdirSync(join(other, 'apps/local'), { recursive: true })
  writeFileSync(join(other, 'apps/local/dist'), 'fixture')
  assert.throws(() => checkManaged(other), /Linux locali/)
})

test('busy loopback stops pnpm run local before changing build outputs or state', async (t) => {
  const dir = scratch(t)
  const { scripts, packageManager } = JSON.parse(readFileSync(join(app, 'package.json'), 'utf8'))
  writeFileSync(
    join(dir, 'package.json'),
    JSON.stringify({
      private: true,
      packageManager,
      scripts: { local: scripts.local, build: 'node build.mjs' },
    }),
  )
  writeFileSync(
    join(dir, 'build.mjs'),
    "import {writeFileSync} from 'node:fs'; writeFileSync('dist/index.html','built')",
  )
  mkdirSync(join(dir, 'scripts'))
  for (const file of ['scripts/desktop.mjs', 'scripts/engine.mjs']) {
    copyFileSync(join(app, file), join(dir, file))
  }
  for (const folder of ['dist', 'apps/local/dist', 'packages/runtime/dist', '.forgecrade/peer']) {
    mkdirSync(join(dir, folder), { recursive: true })
    writeFileSync(join(dir, folder, 'fixture.json'), '{}')
  }
  const options = {
    cwd: dir,
    env: {
      PATH: process.env.PATH,
      HOME: process.env.HOME,
      COREPACK_ENABLE_NETWORK: '0',
      npm_config_offline: 'true',
    },
    timeout: 15000,
    encoding: 'utf8',
  }
  const install = spawnSync('pnpm', ['install', '--offline', '--ignore-scripts'], options)
  assert.equal(install.status, 0)
  const server = createServer((socket) => socket.destroy())
  t.after(() => server.close())
  server.listen(4317, '127.0.0.1')
  await once(server, 'listening')
  const before = inventory(dir)
  const result = spawnSync('pnpm', ['run', 'local'], options)
  assert.equal(result.status, 1)
  assert.match(result.stderr + result.stdout, /4317 non disponibile/)
  assert.deepEqual(inventory(dir), before)
})
