import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { app, browserPath, checkBinaries, checkMounts, detect, probeSandbox } from './engine.mjs'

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
