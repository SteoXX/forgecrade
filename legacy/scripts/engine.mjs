// Shared by the dependency-free doctor, desktop launcher and compiled service.
import { execFileSync } from 'node:child_process'
import {
  closeSync,
  lstatSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
  openSync,
  readFileSync,
  readdirSync,
  readSync,
  realpathSync,
} from 'node:fs'
import { createServer } from 'node:net'
import { machine, release, tmpdir } from 'node:os'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const app = dirname(dirname(fileURLToPath(import.meta.url)))
export class EngineError extends Error {}

export function probeLoopback() {
  return new Promise((resolve, reject) => {
    const listener = createServer((socket) => socket.destroy())
    listener.once('error', () =>
      reject(
        new EngineError(
          'Loopback 127.0.0.1:4317 non disponibile. Chiudi la precedente istanza prima di proseguire.',
        ),
      ),
    )
    listener.listen(4317, '127.0.0.1', () => listener.close(() => resolve(true)))
  })
}

export function detect({ platform, arch, cpu, kernel, wsl }) {
  if (platform === 'win32')
    throw new EngineError('Windows 11: avvia il comando dentro Linux x64 su WSL2.')
  if (platform === 'darwin')
    throw new EngineError(
      'Apple Silicon: avvia il comando nel guest Linux arm64 di Virtualization.framework.',
    )
  if (platform !== 'linux') throw new EngineError('Serve un motore Linux x64 o arm64.')
  if (!((arch === 'x64' && cpu === 'x86_64') || (arch === 'arm64' && cpu === 'aarch64')))
    throw new EngineError('Usa Node Linux nativo per la CPU del kernel, x64 o arm64.')
  if (wsl || /microsoft|wsl/i.test(kernel)) {
    if (!/microsoft-standard-WSL2\b/i.test(kernel) || arch !== 'x64')
      throw new EngineError(
        'Serve WSL2 x64 con kernel Microsoft standard. Controlla la versione della distribuzione.',
      )
    return 'WSL2 x64 · da qualificare'
  }
  return arch === 'arm64' ? 'Linux arm64 · da qualificare' : 'Linux x64'
}

const local = new Set(['ext4', 'xfs', 'btrfs', 'tmpfs'])
const inside = (parent, path) => parent === '/' || path === parent || path.startsWith(parent + '/')
const storageError = () =>
  new EngineError(
    'Usa directory Linux locali distinte e canoniche. Evita condivisioni host, link e mount annidati nello stato o nei progetti.',
  )

const outputs = [
  'dist',
  'apps/local/dist',
  'packages/contracts/dist',
  'packages/domain/dist',
  'packages/runtime/dist',
  'packages/store/dist',
]
export function checkMounts(text, roots, scratch, purpose = 'launch') {
  const ignored = purpose === 'inspect' ? outputs.map((path) => join(roots[0], path)) : []
  const mounts = text
    .trim()
    .split('\n')
    .map((line) => {
      const [fields, details] = line.split(' - ')
      const path = fields
        .split(' ')[4]
        ?.replace(/\\([0-7]{3})/g, (_, oct) => String.fromCharCode(parseInt(oct, 8)))
      if (!path?.startsWith('/') || !details) throw storageError()
      return { path, type: details.split(' ')[0] }
    })
  for (const root of [...roots, '/usr', scratch]) {
    const matches = mounts
      .filter((m) => inside(m.path, root))
      .sort((a, b) => b.path.length - a.path.length)
    const top = matches[0]
    if (!top || !local.has(top.type) || top.path === matches[1]?.path) throw storageError()
    if (
      (roots.includes(root) || root === '/usr') &&
      mounts.some(
        (m) =>
          m.path !== root &&
          inside(root, m.path) &&
          !(root === roots[0] && ignored.some((output) => inside(output, m.path))),
      )
    )
      throw storageError()
  }
}

function canonical(path, optional = false, file = false) {
  const stat = lstatSync(path, { throwIfNoEntry: false })
  if (!stat && optional) return false
  if (
    !stat ||
    (file ? !stat.isFile() || stat.nlink !== 1 : !stat.isDirectory()) ||
    realpathSync(path) !== path
  )
    throw storageError()
  return true
}

// Classify slots during the existing walk, without opening files or walking
// registered projects. Names such as "repo" elsewhere (including Git data)
// carry no directory requirement.
const id = /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i
function expectedKind(tree, parent, name) {
  if (tree === 'peer') return 'file'
  if (tree === 'checks' && !parent) {
    if (id.test(name)) return 'directory'
    if (name.endsWith('.json') && id.test(name.slice(0, -5))) return 'file'
  }
  if (
    tree === 't3-runtime' &&
    ((parent === 'worktrees' && name === 'repo') ||
      (parent === 'worktrees/repo' && /^[a-z0-9-]{1,160}$/.test(name)))
  )
    return 'directory'
  if (tree === 'minutes' && !parent && ['minutes', 'inspect'].includes(name)) return 'directory'
  if (
    (tree === 'minutes' || tree === 'invoice') &&
    parent === 't3-receipts' &&
    /\.(intent|preflight|receipt)$/.test(name)
  )
    return 'file'
  if (tree === 'workflows') {
    if (!parent && id.test(name.replace(/^suggest-/, ''))) return 'directory'
    const [run, slot, child, ...rest] = parent.split('/')
    if (run && !slot && (name === 'repo' || name === 't3-receipts' || id.test(name)))
      return 'directory'
    if (slot === 'repo' && !child && name === '.git') return 'directory'
    if (slot === 't3-receipts' && !child && /\.(intent|preflight|receipt)$/.test(name))
      return 'file'
    if (slot && id.test(slot)) {
      if (!child && ['t3-home', 't3-runtime', 'codex-data', 'intervals'].includes(name))
        return 'directory'
      if (
        child === 't3-runtime' &&
        [...rest, name].join('/').match(/^worktrees(?:\/repo(?:\/[a-z0-9-]+)?)?$/)
      )
        return 'directory'
    }
  }
  if (tree === 'invoice' && !parent && /^(net|tax|total|summary)-[12]$/.test(name))
    return 'directory'
  if (
    tree === 'toy' &&
    parent === 'state/worktrees/repo' &&
    /^factory-m2-task-[a-f0-9]{1,64}$/.test(name)
  )
    return 'directory'
  if (tree === 'snapshots' && !parent && /^[a-f0-9]{64}$/.test(name)) return 'directory'
  if (tree === 'restored' && !parent && /^restore-[A-Za-z0-9]{6}$/.test(name)) return 'directory'
}

// Only descend into application-owned trees. Never follow links, enumerate
// registered repositories, or inspect unrelated data alongside the state.
function managedTree(root, tree) {
  if (!canonical(root, true)) return
  const pending = [root]
  while (pending.length) {
    const dir = pending.pop()
    const parent = dir.slice(root.length + 1)
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name)
      const kind = tree && expectedKind(tree, parent, entry.name)
      if (kind === 'directory' && !entry.isDirectory()) throw storageError()
      if (kind === 'file') canonical(path, false, true)
      else if (entry.isDirectory()) {
        canonical(path)
        pending.push(path)
      } else if (entry.isSymbolicLink()) throw storageError()
    }
  }
}

export function checkManaged(app, live = false, purpose = 'launch') {
  const state = join(app, '.forgecrade')
  const area = live === 'pilot' ? join(state, 'pilot') : live ? join(state, 't3-plan') : state
  canonical(state, true)
  const existing = canonical(area, true)
  canonical(join(area, 'projects'), true)
  canonical(join(area, 'service-owner'), true)
  if (live === 'pilot') {
    canonical(join(area, 'pilot.id'), true, true)
    managedTree(join(area, 'projects', 'Pilot'), 'pilot')
  }
  for (const name of [
    'peer',
    'toy',
    'invoice',
    'checks',
    'workflows',
    'snapshots',
    'restored',
    ...(live === true ? ['minutes', 't3-home', 't3-runtime', 'codex-data', 'intervals'] : []),
  ])
    managedTree(join(area, name), name)
  for (const name of [
    'toy/repo',
    'toy/state',
    'toy/state/worktrees',
    'toy/state/worktrees/repo',
    'invoice/repo',
    'invoice/t3-receipts',
    ...(live === true ? ['minutes/repo', 'minutes/t3-receipts', 't3-runtime/worktrees'] : []),
  ])
    canonical(join(area, name), true)
  for (const suffix of ['', '-wal', '-shm', '-journal'])
    canonical(join(area, 'state.sqlite' + suffix), true, true)
  if (existing)
    for (const name of readdirSync(area))
      if (/^state\.sqlite\.(check|suggest)-.*\.json$/.test(name))
        canonical(join(area, name), false, true)
  if (purpose === 'inspect') return
  for (const path of outputs) {
    const parts = path.split('/')
    let parent = app
    for (const part of parts.slice(0, -1)) {
      parent = join(parent, part)
      canonical(parent, true)
    }
    managedTree(join(app, path))
  }
}

export function inspectEngine(live = false, purpose = 'launch') {
  const label = detect({
    platform: process.platform,
    arch: process.arch,
    cpu: machine(),
    kernel: release(),
    wsl: !!(process.env.WSL_INTEROP || process.env.WSL_DISTRO_NAME),
  })
  try {
    const state = join(app, '.forgecrade')
    const area = live === 'pilot' ? join(state, 'pilot') : live ? join(state, 't3-plan') : state
    const projects = process.env.FORGECRADE_PROJECT_ROOT
    const scratch = tmpdir()
    canonical(app)
    canonical(scratch)
    const roots = [app]
    if (projects !== undefined) {
      if (
        !isAbsolute(projects) ||
        resolve(projects) !== projects ||
        inside(projects, app) ||
        projects === area ||
        projects === state
      )
        throw storageError()
      canonical(projects)
      roots.push(projects)
    }
    checkMounts(readFileSync('/proc/self/mountinfo', 'utf8'), roots, scratch, purpose)
    checkManaged(app, live, purpose)
  } catch {
    throw storageError()
  }
  if (live === true && (process.arch !== 'x64' || /microsoft|wsl/i.test(release())))
    throw new EngineError(
      'T3 resta limitato a Linux x64 qualificato. Avvia il profilo locale sintetico.',
    )
  return label
}

export function probeSandbox(execute = execFileSync) {
  let stage
  try {
    stage = mkdtempSync(join(tmpdir(), 'forgecrade-sandbox-'))
    writeFileSync(
      join(stage, 'probe.mjs'),
      `
import { readFileSync, existsSync } from 'node:fs'
import { test } from 'node:test'
import assert from 'node:assert/strict'
test('isolated runner', () => {
  const links = readFileSync('/proc/net/dev','utf8').trim().split('\\n').slice(2)
  assert.equal(links.length,1)
  assert.ok(links[0].trim().startsWith('lo:'))
  assert.ok(!existsSync('/home') && !process.env.HOME)
  const mounts = readFileSync('/proc/self/mountinfo','utf8').split('\\n').map(line=>line.split(' '))
  for(const path of ['/check','/usr']) assert.ok(mounts.some(row=>row[4]===path && row[5].split(',').includes('ro')))
  assert.equal(process.arch, ${JSON.stringify(process.arch)})
  assert.equal(process.version, ${JSON.stringify(process.version)})
})
`,
      { flag: 'wx' },
    )
    const output = execute(
      '/usr/bin/bwrap',
      [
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
        stage,
        '/check',
        '--chdir',
        '/check',
        '/usr/bin/prlimit',
        '--cpu=4',
        '--as=2147483648',
        '--nproc=1024',
        '--',
        '/usr/bin/node',
        '--test',
        '/check/probe.mjs',
      ],
      {
        env: { PATH: '/usr/bin:/bin' },
        stdio: ['ignore', 'pipe', 'pipe'],
        timeout: 8000,
        encoding: 'utf8',
      },
    )
    if (!/^# pass 1$/m.test(output)) throw new Error()
  } catch {
    throw new EngineError(
      'Sandbox non confermata. Verifica Bubblewrap, namespace utente e rete, prlimit e Node di sistema. Avvio interrotto.',
    )
  } finally {
    if (stage) rmSync(stage, { recursive: true, force: true })
  }
}

function nativeBinary(path, arch) {
  const fd = openSync(path, 'r')
  try {
    const header = Buffer.alloc(64)
    return (
      readSync(fd, header, 0, 64, 0) === 64 &&
      [2, 3].includes(header.readUInt16LE(16)) &&
      header.subarray(0, 6).toString('hex') === '7f454c460201' &&
      header.readUInt16LE(18) === { x64: 62, arm64: 183 }[arch]
    )
  } finally {
    closeSync(fd)
  }
}

export function report(error) {
  console.error(
    'FAIL ' +
      (error instanceof EngineError
        ? error.message
        : 'Motore non disponibile. Esegui node scripts/release-doctor.mjs dalla copia Linux.'),
  )
  process.exitCode = 1
}

export function browserPath(arch = process.arch) {
  return arch === 'arm64' ? '/usr/bin/chromium' : '/usr/bin/google-chrome'
}

export function checkBinaries(t3, codex, arch) {
  try {
    if (!isAbsolute(t3) || !isAbsolute(codex) || !t3.endsWith('/t3') || !codex.endsWith('/codex'))
      return false
    return [t3, codex, join(dirname(codex), 'codex-code-mode-host')].every((path) => {
      const stat = lstatSync(path)
      return stat.isFile() && !!(stat.mode & 0o111) && nativeBinary(path, arch)
    })
  } catch {
    return false
  }
}
