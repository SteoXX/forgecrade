import { execFile, execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { addAbortListener } from 'node:events'
import { lstatSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { lstat, opendir } from 'node:fs/promises'
import { dirname, join, relative, resolve } from 'node:path'
import { env, gitOptions, regular } from '@forgecrade/runtime'

export type CaseId = 'q1' | 'q2'
export const fullSha = /^[a-f0-9]{40}$/

export interface CaseV1 {
  version: 1
  caseId: CaseId
  baseSha: string
  briefDigest: string
  suiteDigest: string
  environmentDigest: string
}

type Progress = { passed: null; total: number | null } | { passed: number; total: number }

export type CheckOutcome =
  | { status: 'pass'; exitCode: 0; passed: number; total: number; reason: null }
  | { status: 'fail'; exitCode: 1; passed: number; total: number; reason: 'assertions_failed' }
  | ({
      status: 'timeout'
      exitCode: null
      reason: 'deadline' | 'suite_timeout' | 'snapshot_timeout'
    } & Progress)
  | ({
      status: 'error'
      exitCode: number | null
      reason:
        | 'aborted'
        | 'invalid_snapshot'
        | 'staging_io'
        | 'output_limit'
        | 'sandbox_or_process'
        | 'unverified_tap'
    } & Progress)
  | { status: 'skipped'; exitCode: null; passed: null; total: null; reason: 'aborted' }

export type CheckV1 = CheckOutcome & {
  version: 1
  caseId: CaseId
  candidateSha: string
  suiteDigest: string
  checkId: string
  durationMs: number | null
}

export function canonical(value: unknown): string {
  if (
    value === null ||
    typeof value === 'string' ||
    typeof value === 'boolean' ||
    Number.isSafeInteger(value)
  )
    return JSON.stringify(value)
  if (Array.isArray(value)) return '[' + Array.from(value, canonical).join(',') + ']'
  if (typeof value !== 'object' || Object.getPrototypeOf(value) !== Object.prototype) {
    throw new Error('Invalid canonical value')
  }
  return (
    '{' +
    Object.entries(value)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .map(([key, field]) => {
        if (!/^[\x20-\x7e]+$/.test(key)) throw new Error('Invalid field')
        return JSON.stringify(key) + ':' + canonical(field)
      })
      .join(',') +
    '}'
  )
}

export function digest(value: string | Buffer) {
  return createHash('sha256').update(value).digest('hex')
}

export const sandbox = [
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
]
export const gitReadTimeoutMs = 5000
export const metadataEntryLimit = 4096
const localGitEnv = { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' }
const gitConfig =
  '[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tlogallrefupdates = true\n'
const indirectMetadata = new Set([
  'commondir',
  'gitdir',
  'config.worktree',
  'shallow',
  'info/grafts',
  'objects/info/alternates',
  'objects/info/http-alternates',
])

const fixedDate = '2001-01-01T00:00:00Z'
export function gitBytes(repo: string, ...args: string[]) {
  try {
    return execFileSync(
      '/usr/bin/git',
      [
        ...gitOptions,
        '-c',
        'user.name=Coda',
        '-c',
        'user.email=coda@example.invalid',
        '-c',
        'commit.gpgSign=false',
        ...args,
      ],
      {
        cwd: repo,
        timeout: 5000,
        maxBuffer: 65536,
        stdio: ['ignore', 'pipe', 'pipe'],
        env: {
          ...localGitEnv,
          GIT_AUTHOR_DATE: fixedDate,
          GIT_COMMITTER_DATE: fixedDate,
        },
      },
    )
  } catch {
    throw new Error('Coda Git operation failed')
  }
}

export function git(repo: string, ...args: string[]) {
  return gitBytes(repo, ...args)
    .toString('utf8')
    .trimEnd()
}

const source = {
  'cli.mjs': `import { readFileSync } from 'node:fs'
import { select } from './src/select.mjs'
import { ids } from './src/summary.mjs'

const jobs = JSON.parse(readFileSync(0, 'utf8'))
for (const id of ids(select(jobs))) console.log(id)
`,
  'src/select.mjs': `export function select(jobs) {
  return jobs
}
`,
  'src/summary.mjs': `export function ids(jobs) {
  return jobs.map(({ id }) => id)
}
`,
  'test/cli.test.mjs': `import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import test from 'node:test'

function cli(jobs) {
  const { status, stdout, stderr } = spawnSync(process.execPath, ['cli.mjs'], {
    input: JSON.stringify(jobs), encoding: 'utf8',
  })
  assert.equal(status, 0)
  assert.equal(stderr, '')
  return stdout
}

test('IDs in input order', () => {
  assert.equal(cli([
    { id: 'b', owner: 'Gio', status: 'open', minutes: 0 },
    { id: 'a', owner: 'Gio', status: 'done', minutes: 3 },
  ]), 'b\\na\\n')
})

test('no output for empty input', () => assert.equal(cli([]), ''))
`,
  'test/select.test.mjs': `import assert from 'node:assert/strict'
import test from 'node:test'
import { select } from '../src/select.mjs'

test('selection defaults to all jobs', () => {
  const jobs = [{ id: 'a', owner: 'Gio', status: 'open', minutes: 3 }]
  assert.deepEqual(select(jobs), jobs)
})
`,
  'test/summary.test.mjs': `import assert from 'node:assert/strict'
import test from 'node:test'
import { ids } from '../src/summary.mjs'

test('ID projection preserves order', () => {
  const jobs = [{ id: 'b' }, { id: 'a' }]
  assert.deepEqual(ids(jobs), ['b', 'a'])
})
`,
}
export const files = Object.keys(source)
export const baseSha = '4cdd925db90822d92c7e1d12800a21e671c6b4d6'
export const visible = {
  unit: ['--test', 'test/select.test.mjs', 'test/summary.test.mjs'],
  cli: ['--test', 'test/cli.test.mjs'],
}
export const fixtureHashes = Object.fromEntries(
  Object.entries(source).map(([name, body]) => [name, digest(body)]),
)

const common = {
  legacy: 'Senza argomenti stampa gli ID, uno per riga in ordine di ingresso. [] non stampa byte.',
  usage:
    'Flag sconosciuto, valore vuoto o mancante, argomenti extra e stato invalido: exit 2, stdout vuoto e stderr "usage" seguito da newline.',
}
export const briefs = {
  q1: {
    request: 'Aggiungi il filtro per stato a node cli.mjs.',
    constraints:
      'Input stdin: array JSON di lavori validi con id stringa univoca, owner stringa, status open o done, minutes intero non negativo e somme sicure. Successo: exit 0 e stderr vuoto.',
    criteria: {
      ...common,
      status:
        '--status open|done restituisce JSON con sole chiavi ids (ordine di ingresso) e minutes (somma filtrata).',
      empty: 'Input vuoto o senza match restituisce ids vuoto e minutes zero.',
    },
  },
  q2: {
    request:
      'Aggiungi il filtro per proprietario alla CLI dalla stessa base, indipendentemente da Q1.',
    constraints:
      'Input stdin: array JSON di lavori validi con id stringa univoca, owner stringa, status open o done, minutes intero non negativo e somme sicure. Successo: exit 0 e stderr vuoto.',
    criteria: {
      ...common,
      owner:
        '--owner NAME confronta esattamente, distinguendo maiuscole e minuscole, e restituisce JSON con sole chiavi open e done e i rispettivi conteggi.',
      empty: 'Input vuoto o senza match restituisce entrambi i conteggi a zero.',
    },
  },
}

function realDirectory(path: string) {
  const resolved = resolve(path)
  if (
    path.split('/').includes('..') ||
    realpathSync.native(path) !== resolved ||
    !lstatSync(resolved).isDirectory()
  ) {
    throw new Error('Expected canonical Coda directory')
  }
  return resolved
}

export function generate(destination: string) {
  const repo = resolve(destination)
  if (
    destination.split('/').includes('..') ||
    realDirectory(dirname(destination)) !== dirname(repo)
  ) {
    throw new Error('Expected Coda destination in a real parent')
  }
  mkdirSync(repo, { mode: 0o700 })
  git(repo, 'init', '--quiet', '--initial-branch=main', '--object-format=sha1', '--template=')
  writeFileSync(join(repo, '.git', 'config'), gitConfig)
  mkdirSync(join(repo, 'src'))
  mkdirSync(join(repo, 'test'))
  for (const [file, body] of Object.entries(source)) writeFileSync(join(repo, file), body)
  git(repo, 'add', '--', ...files)
  git(repo, 'commit', '--quiet', '-m', 'Coda fixture base')
  const sha = git(repo, 'rev-parse', 'HEAD')
  if (sha !== baseSha || git(repo, 'remote') !== '') throw new Error('Unexpected Coda base')
  return sha
}

async function inspectMetadata(metadata: string, signal: AbortSignal) {
  const queue = [metadata]
  let remaining = metadataEntryLimit
  for (const root of queue) {
    signal.throwIfAborted()
    for await (const entry of await opendir(realDirectory(root))) {
      signal.throwIfAborted()
      const path = join(root, entry.name)
      const name = relative(metadata, path)
      if (--remaining < 0 || indirectMetadata.has(name) || name.endsWith('.promisor')) {
        throw new Error('Unsupported Coda Git metadata')
      }
      const info = await lstat(path)
      if (info.isDirectory()) queue.push(path)
      else if (!info.isFile() || info.nlink !== 1) throw new Error('Linked Coda Git metadata')
    }
  }
}

function readGit(objects: string, signal: AbortSignal, args: string[]): Promise<Buffer> {
  signal.throwIfAborted()
  return new Promise((resolve, reject) => {
    const child = execFile(
      '/usr/bin/bwrap',
      [
        ...sandbox,
        ...Object.entries(localGitEnv).flatMap(([key, value]) => ['--setenv', key, value]),
        '--dir',
        '/repo/.git/refs',
        '--ro-bind-data',
        '0',
        '/repo/.git/HEAD',
        '--ro-bind',
        objects,
        '/repo/.git/objects',
        '--tmpfs',
        '/repo/.git/objects/info',
        '--chdir',
        '/repo',
        '/usr/bin/git',
        '--git-dir=/repo/.git',
        '--work-tree=/repo',
        ...gitOptions,
        ...args,
      ],
      {
        env,
        encoding: 'buffer',
        maxBuffer: 65536,
        killSignal: 'SIGKILL',
      },
      (error, stdout) => {
        abort[Symbol.dispose]()
        if (error || signal.aborted) reject(new Error('Coda Git read failed'))
        else resolve(stdout)
      },
    )
    const abort = addAbortListener(signal, () => child.kill('SIGKILL'))
    child.stdin?.on('error', () => {
      /* An early child exit is classified by the callback. */
    })
    child.stdin?.end('ref: refs/heads/main\n')
  })
}

export async function readCommit(path: string, sha: string, signal: AbortSignal) {
  signal.throwIfAborted()
  if (!fullSha.test(sha)) throw new Error('Invalid Coda commit')
  const repo = realDirectory(path)
  const metadata = realDirectory(join(repo, '.git'))
  const objects = realDirectory(join(metadata, 'objects'))
  realDirectory(join(objects, 'info'))
  regular(join(metadata, 'config'), gitConfig)
  await inspectMetadata(metadata, signal)

  // Git sees only the object store. HEAD is synthetic, and alternates and cache
  // metadata under objects/info are hidden even if the repository changes during the read.
  const read = (...args: string[]) => readGit(objects, signal, args)
  const type = (await read('cat-file', '-t', sha)).toString('utf8')
  if (type !== 'commit\n') throw new Error('Invalid Coda commit')
  await read('merge-base', '--is-ancestor', baseSha, sha)
  const tree = (await read('ls-tree', '-rz', '--full-tree', sha)).toString('utf8').split('\0')
  if (tree.pop() !== '' || tree.length !== files.length) throw new Error('Invalid Coda tree')
  const pending = new Set(files)
  const snapshot = new Map<string, Buffer>()
  for (const entry of tree) {
    const match = /^100644 blob ([a-f0-9]{40})\t([^\n]+)$/.exec(entry)
    const oid = match?.[1]
    const file = match?.[2]
    if (!oid || !file || !pending.delete(file)) throw new Error('Invalid Coda path')
    const body = await read('cat-file', 'blob', oid)
    const actual = createHash('sha1')
      .update('blob ' + body.length + '\0')
      .update(body)
      .digest('hex')
    if (body.length > 8192 || actual !== oid) throw new Error('Invalid Coda blob')
    snapshot.set(file, body)
  }
  return snapshot
}

export function scriptDigest(url: string) {
  return digest(readFileSync(new URL(url)))
}
