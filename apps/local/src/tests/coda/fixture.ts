import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { lstatSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { env, gitOptions } from '@forgecrade/runtime'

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
  | ({ status: 'timeout'; exitCode: null; reason: 'deadline' | 'suite_timeout' } & Progress)
  | ({
      status: 'error'
      exitCode: number | null
      reason:
        'aborted' | 'invalid_snapshot' | 'output_limit' | 'sandbox_or_process' | 'unverified_tap'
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
          ...env,
          GIT_AUTHOR_DATE: fixedDate,
          GIT_COMMITTER_DATE: fixedDate,
          GIT_NO_REPLACE_OBJECTS: '1',
          GIT_NO_LAZY_FETCH: '1',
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
  mkdirSync(join(repo, 'src'))
  mkdirSync(join(repo, 'test'))
  for (const [file, body] of Object.entries(source)) writeFileSync(join(repo, file), body)
  git(repo, 'add', '--', ...files)
  git(repo, 'commit', '--quiet', '-m', 'Coda fixture base')
  const sha = git(repo, 'rev-parse', 'HEAD')
  if (sha !== baseSha || git(repo, 'remote') !== '') throw new Error('Unexpected Coda base')
  return sha
}

export function readCommit(path: string, sha: string) {
  const repo = realDirectory(path)
  const gitDir = realDirectory(join(repo, '.git'))
  if (
    git(repo, 'rev-parse', '--show-toplevel') !== repo ||
    git(repo, 'rev-parse', '--path-format=absolute', '--git-dir') !== gitDir ||
    git(repo, 'rev-parse', '--path-format=absolute', '--git-common-dir') !== gitDir
  ) {
    throw new Error('Expected Coda Git root')
  }
  if (!fullSha.test(sha) || git(repo, 'cat-file', '-t', sha) !== 'commit' || git(repo, 'remote')) {
    throw new Error('Invalid Coda commit')
  }
  git(repo, 'merge-base', '--is-ancestor', baseSha, sha)
  const tree = gitBytes(repo, 'ls-tree', '-rz', '--full-tree', sha).toString('utf8').split('\0')
  if (tree.pop() !== '' || tree.length !== files.length) throw new Error('Invalid Coda tree')
  const pending = new Set(files)
  const snapshot = new Map<string, Buffer>()
  for (const entry of tree) {
    const match = /^100644 blob ([a-f0-9]{40})\t([^\n]+)$/.exec(entry)
    const oid = match?.[1]
    const file = match?.[2]
    if (!oid || !file || !pending.delete(file)) throw new Error('Invalid Coda path')
    const body = gitBytes(repo, 'cat-file', 'blob', oid)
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
