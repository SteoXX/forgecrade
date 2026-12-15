import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { addAbortListener } from 'node:events'
import { lstatSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { lstat, opendir } from 'node:fs/promises'
import { Writable } from 'node:stream'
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

type Progress = { passed: number | null; total: number } | { passed: null; total: null }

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
        | 'cleanup_io'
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

const sandbox = [
  '--die-with-parent',
  '--unshare-all',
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
export const outputBytes = 65536
export const sandboxResources = {
  cpuSeconds: 4,
  addressSpaceBytes: 2147483648,
  processLimit: 1024,
}
export const prlimit = [
  '/usr/bin/prlimit',
  '--cpu=' + sandboxResources.cpuSeconds,
  '--as=' + sandboxResources.addressSpaceBytes,
  '--nproc=' + sandboxResources.processLimit,
  '--',
]
export const graphLimits = { commits: 32, objects: 320, bytes: 2097152, blobBytes: 8192 }

type SandboxStop = 'aborted' | 'output_limit' | 'spawn_error'
type SandboxResult = {
  code: number | null
  stdout: Buffer
  stderr: Buffer
  stopped: SandboxStop | null
}

export function runSandbox(
  args: string[],
  input: string,
  signal: AbortSignal,
  {
    maxOutput = outputBytes,
    fd3,
    lockFd,
  }: {
    maxOutput?: number
    fd3?: string
    lockFd?: number | undefined
  } = {},
): Promise<SandboxResult> {
  const empty = { code: null, stdout: Buffer.alloc(0), stderr: Buffer.alloc(0) }
  if (signal.aborted) return Promise.resolve({ ...empty, stopped: 'aborted' })
  return new Promise((resolve) => {
    // The host process starts a new session. Keep Bubblewrap's namespace init in
    // this group so stopping it also closes pipes inherited from an exited launcher.
    const sync = lockFd === undefined ? [] : ['--sync-fd', '4']
    const child = spawn('/usr/bin/bwrap', [...sandbox, ...sync, ...args], {
      env,
      detached: true,
      stdio: ['pipe', 'pipe', 'pipe', fd3 === undefined ? 'ignore' : 'pipe', lockFd ?? 'ignore'],
    })
    let stopped: SandboxStop | null = null
    function stop(reason: SandboxStop) {
      if (stopped) return
      stopped = reason
      if (child.pid === undefined) return
      try {
        process.kill(-child.pid, 'SIGKILL')
      } catch {
        // The entire group may already have exited.
        child.kill('SIGKILL')
      }
    }
    function collect(stream: NodeJS.ReadableStream | null) {
      const chunks: Buffer[] = []
      let size = 0
      stream?.on('data', (chunk: Buffer) => {
        if (stopped) return
        size += chunk.length
        if (size > maxOutput) stop('output_limit')
        else chunks.push(chunk)
      })
      return chunks
    }
    const stdout = collect(child.stdout)
    const stderr = collect(child.stderr)
    const abort = addAbortListener(signal, () => stop('aborted'))
    child.once('error', () => stop('spawn_error'))
    child.once('close', (code) => {
      abort[Symbol.dispose]()
      resolve({ code, stdout: Buffer.concat(stdout), stderr: Buffer.concat(stderr), stopped })
    })
    child.stdin?.on('error', () => {
      /* An early child exit is classified on close. */
    })
    child.stdin?.end(input)
    const extra = child.stdio[3]
    if (fd3 !== undefined && extra instanceof Writable) {
      extra.on('error', () => {
        /* An early child exit is classified on close. */
      })
      extra.end(fd3)
    }
  })
}

export const gitReadTimeoutMs = 5000
export const metadataEntryLimit = 4096
export const localGitEnv = { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' }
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

function* seedSteps(destination: string): Generator<string[], string, string> {
  const repo = resolve(destination)
  if (
    destination.split('/').includes('..') ||
    realDirectory(dirname(destination)) !== dirname(repo)
  ) {
    throw new Error('Expected Coda destination in a real parent')
  }
  mkdirSync(repo, { mode: 0o700 })
  yield ['init', '--quiet', '--initial-branch=main', '--object-format=sha1', '--template=']
  writeFileSync(join(repo, '.git', 'config'), gitConfig)
  mkdirSync(join(repo, 'src'))
  mkdirSync(join(repo, 'test'))
  for (const [file, body] of Object.entries(source)) writeFileSync(join(repo, file), body)
  yield ['add', '--', ...files]
  yield ['commit', '--quiet', '-m', 'Coda fixture base']
  const sha = yield ['rev-parse', 'HEAD']
  if (sha !== baseSha || (yield ['remote']) !== '') throw new Error('Unexpected Coda base')
  return sha
}

export function generate(destination: string) {
  const steps = seedSteps(destination)
  let step = steps.next()
  while (!step.done) step = steps.next(git(resolve(destination), ...step.value))
  return step.value
}

export async function seedCoda(
  repo: string,
  command: (args: string[]) => Promise<string>,
  guard: () => Promise<void>,
) {
  const steps = seedSteps(repo)
  await guard()
  let step = steps.next()
  while (!step.done) {
    await guard()
    const output = await command(step.value)
    await guard()
    step = steps.next(output)
  }
  return step.value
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

async function readGit(
  objects: string,
  signal: AbortSignal,
  args: string[],
  lockFd?: number,
  input?: string,
) {
  const result = await runSandbox(
    [
      ...Object.entries(localGitEnv).flatMap(([key, value]) => ['--setenv', key, value]),
      '--dir',
      '/repo/.git/refs',
      '--ro-bind-data',
      '3',
      '/repo/.git/HEAD',
      '--ro-bind',
      objects,
      '/repo/.git/objects',
      '--tmpfs',
      '/repo/.git/objects/info',
      '--chdir',
      '/repo',
      ...prlimit,
      '/usr/bin/git',
      '--git-dir=/repo/.git',
      '--work-tree=/repo',
      ...gitOptions,
      ...args,
    ],
    input ?? '',
    signal,
    {
      fd3: 'ref: refs/heads/main\n',
      lockFd,
      maxOutput: input === undefined ? outputBytes : graphLimits.bytes,
    },
  )
  signal.throwIfAborted()
  if (result.code !== 0 || result.stopped) throw new Error('Coda Git read failed')
  return result.stdout
}

type GitObject = { type: 'commit' | 'tree' | 'blob'; bytes: Buffer }
type GitGraph = Map<string, GitObject>

function verifyBatch(ids: readonly string[], raw: Buffer): GitGraph {
  const objects: GitGraph = new Map()
  let offset = 0
  for (const id of ids) {
    const end = raw.indexOf(10, offset)
    if (end < 0 || end - offset > 80) throw new Error('Invalid Coda object header')
    const match = /^([a-f0-9]{40}) (commit|tree|blob) (0|[1-9]\d*)$/.exec(
      raw.toString('latin1', offset, end),
    )
    const type = match?.[2]
    const size = Number(match?.[3])
    const bodyStart = end + 1
    const bodyEnd = bodyStart + size
    if (
      match?.[1] !== id ||
      !Number.isSafeInteger(size) ||
      raw[bodyEnd] !== 10 ||
      (type !== 'commit' && type !== 'tree' && type !== 'blob') ||
      (type === 'blob' && size > graphLimits.blobBytes)
    )
      throw new Error('Invalid Coda object frame')
    const bytes = raw.subarray(bodyStart, bodyEnd)
    const actual = createHash('sha1')
      .update(type + ' ' + size + '\0')
      .update(bytes)
      .digest('hex')
    if (actual !== id) throw new Error('Invalid Coda object hash')
    objects.set(id, { type, bytes })
    offset = bodyEnd + 1
  }
  if (offset !== raw.length) throw new Error('Unexpected Coda object data')
  return objects
}

function objectBytes(graph: GitGraph, id: string, type: GitObject['type']) {
  const object = graph.get(id)
  if (object?.type !== type) throw new Error('Missing Coda object')
  return object.bytes
}

function verifyAncestry(graph: GitGraph, tip: string) {
  const queue = [tip]
  const visited = new Set<string>()
  let tipTree: string | undefined
  for (const id of queue) {
    if (visited.has(id)) continue
    visited.add(id)
    if (visited.size > graphLimits.commits) throw new Error('Coda commit limit exceeded')
    const headers = objectBytes(graph, id, 'commit')
      .toString('utf8')
      .split('\n\n', 1)[0]
      ?.split('\n')
    const tree = /^tree ([a-f0-9]{40})$/.exec(headers?.[0] ?? '')?.[1]
    if (!tree) throw new Error('Invalid Coda commit tree')
    objectBytes(graph, tree, 'tree')
    if (id === tip) tipTree = tree
    const parents: string[] = []
    const afterTree = headers?.slice(1) ?? []
    for (const line of afterTree) {
      if (!line.startsWith('parent ')) break
      parents.push(line)
    }
    if (afterTree.slice(parents.length).some((line) => line.startsWith('parent '))) {
      throw new Error('Parent outside Coda commit ancestry block')
    }
    if (id === baseSha ? parents.length !== 0 : parents.length === 0) {
      throw new Error('Invalid Coda ancestry')
    }
    for (const parent of parents) {
      const oid = parent.slice(7)
      if (!fullSha.test(oid)) throw new Error('Invalid Coda parent')
      objectBytes(graph, oid, 'commit')
      queue.push(oid)
    }
  }
  if (!tipTree || !visited.has(baseSha)) throw new Error('Coda base is absent from ancestry')
  return tipTree
}

function snapshotFiles(graph: GitGraph, tree: string) {
  const pending = new Set(files)
  const directories = new Set(['src', 'test'])
  const snapshot = new Map<string, Buffer>()
  const queue = [{ id: tree, path: '' }]
  for (const { id, path } of queue) {
    const bytes = objectBytes(graph, id, 'tree')
    let offset = 0
    while (offset < bytes.length) {
      const end = bytes.indexOf(0, offset)
      if (end < 0 || end + 21 > bytes.length) throw new Error('Invalid Coda tree entry')
      const entry = /^(100644|40000) ([A-Za-z0-9.-]+)$/.exec(bytes.toString('latin1', offset, end))
      const mode = entry?.[1]
      const name = entry?.[2]
      if (!name) throw new Error('Invalid Coda tree path')
      const oid = bytes.toString('hex', end + 1, end + 21)
      if (mode === '40000' && path === '' && directories.delete(name)) {
        queue.push({ id: oid, path: name + '/' })
      } else if (mode === '100644' && pending.delete(path + name)) {
        snapshot.set(path + name, objectBytes(graph, oid, 'blob'))
      } else {
        throw new Error('Unexpected Coda tree path')
      }
      offset = end + 21
    }
  }
  if (pending.size || directories.size) throw new Error('Incomplete Coda tree')
  return snapshot
}

export async function readCommit(path: string, sha: string, signal: AbortSignal, lockFd?: number) {
  signal.throwIfAborted()
  if (!fullSha.test(sha)) throw new Error('Invalid Coda commit')
  const repo = realDirectory(path)
  const metadata = realDirectory(join(repo, '.git'))
  const objects = realDirectory(join(metadata, 'objects'))
  realDirectory(join(objects, 'info'))
  regular(join(metadata, 'config'), gitConfig)
  await inspectMetadata(metadata, signal)

  // Git enumerates the bounded graph. Only independently hashed bytes are used
  // to establish ancestry and construct the snapshot.
  const listing = await readGit(
    objects,
    signal,
    [
      'rev-list',
      '--objects',
      '--no-object-names',
      '--missing=error',
      '--max-count=' + (graphLimits.commits + 1),
      sha,
    ],
    lockFd,
  )
  const ids = listing.toString('latin1').split('\n')
  if (
    ids.pop() !== '' ||
    ids.length > graphLimits.objects ||
    !ids.includes(sha) ||
    !ids.every((id) => fullSha.test(id)) ||
    new Set(ids).size !== ids.length
  )
    throw new Error('Invalid Coda object listing')
  const raw = await readGit(objects, signal, ['cat-file', '--batch'], lockFd, ids.join('\n') + '\n')
  const graph = verifyBatch(ids, raw)
  return snapshotFiles(graph, verifyAncestry(graph, sha))
}

export function scriptDigest(url: string) {
  return digest(readFileSync(new URL(url)))
}
