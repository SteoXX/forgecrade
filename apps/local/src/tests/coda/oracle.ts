import { execFile, execFileSync } from 'node:child_process'
import { isDeepStrictEqual } from 'node:util'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { env } from '@forgecrade/runtime'
import {
  baseSha,
  briefs,
  canonical,
  digest,
  files,
  fixtureHashes,
  fullSha,
  git,
  scriptDigest,
  stageCommit,
  visible,
  type CaseId,
  type CaseV1,
  type CheckV1,
} from './fixture.js'

const timeoutMs = 2000
const suiteTimeoutMs = 8000
const outputBytes = 65536
const cpuSeconds = 4
const addressSpaceBytes = 2147483648
const processLimit = 1024
const marker = 'coda-node-started\n'
const node = '/usr/bin/node'

type Status = 'open' | 'done'
type Job = { id: string; owner: string; status: Status; minutes: number }
const jobs: Job[] = [
  { id: 'z7', owner: 'Lia', status: 'open', minutes: 3 },
  { id: 'b2', owner: 'Lia', status: 'done', minutes: 5 },
  { id: 'g4', owner: 'Teo', status: 'open', minutes: 0 },
  { id: 'a1', owner: 'lia', status: 'open', minutes: 8 },
  { id: 'm9', owner: 'Lia', status: 'done', minutes: 0 },
  { id: 'k8', owner: 'Lia', status: 'open', minutes: 0 },
]
type Vector = {
  criterion: string
  args: string[]
  input: Job[]
  expected:
    | {
        exitCode: 0
        stdout: string | { ids: string[]; minutes: number } | { open: number; done: number }
      }
    | { exitCode: 2; stdout: '' }
}

const legacy: Vector[] = [
  {
    criterion: 'legacy',
    args: [],
    input: jobs,
    expected: { exitCode: 0, stdout: 'z7\nb2\ng4\na1\nm9\nk8\n' },
  },
  { criterion: 'legacy', args: [], input: [], expected: { exitCode: 0, stdout: '' } },
]

function usage(...args: string[]): Vector {
  return { criterion: 'usage', args, input: jobs, expected: { exitCode: 2, stdout: '' } }
}

function status(
  value: string,
  input: Job[],
  ids: string[],
  minutes: number,
  criterion = 'status',
): Vector {
  return {
    criterion,
    args: ['--status', value],
    input,
    expected: { exitCode: 0, stdout: { ids, minutes } },
  }
}

function owner(
  value: string,
  input: Job[],
  open: number,
  done: number,
  criterion = 'owner',
): Vector {
  return {
    criterion,
    args: ['--owner', value],
    input,
    expected: { exitCode: 0, stdout: { open, done } },
  }
}

const sealed = {
  q1: [
    status('open', jobs, ['z7', 'g4', 'a1', 'k8'], 11),
    status('done', jobs, ['b2', 'm9'], 5),
    status('open', jobs.slice(2, 3), ['g4'], 0),
    status('done', jobs.slice(2, 3), [], 0, 'empty'),
    status('open', [], [], 0, 'empty'),
    usage('--status', 'waiting'),
    usage('--unexpected', 'open'),
    usage('--status'),
    usage('--status', ''),
    usage('--status', 'open', 'more'),
  ],
  q2: [
    owner('Lia', jobs, 2, 2),
    owner('lia', jobs, 1, 0),
    owner('Teo', jobs, 1, 0),
    owner('LIA', jobs, 0, 0, 'empty'),
    owner('Lia', [], 0, 0, 'empty'),
    usage('--unexpected', 'Lia'),
    usage('--owner'),
    usage('--owner', ''),
    usage('--owner', 'Lia', 'more'),
  ],
}

function binaryVersion(path: string, ...args: string[]) {
  return execFileSync(path, args, { env, encoding: 'utf8', timeout: 5000 }).trim()
}

export const environment = {
  arch: process.arch,
  platform: process.platform,
  launcherNode: process.version,
  node: binaryVersion(node, '--version'),
  git: git('.', '--version'),
  bubblewrap: binaryVersion('/usr/bin/bwrap', '--version'),
  prlimit: binaryVersion('/usr/bin/prlimit', '--version'),
  sandbox: 'private namespaces; read-only /usr and /check; no host environment',
}

export function manifest(caseId: CaseId) {
  const oracle = scriptDigest(import.meta.url)
  const brief = briefs[caseId]
  const visibleChecks = {
    unit: digest(
      canonical({
        files: [fixtureHashes['test/select.test.mjs'], fixtureHashes['test/summary.test.mjs']],
        command: visible.unit,
        oracle,
      }),
    ),
    cli: digest(
      canonical({
        files: [fixtureHashes['test/cli.test.mjs']],
        command: visible.cli,
        oracle,
      }),
    ),
  }
  const suite = {
    files,
    limits: {
      timeoutMs,
      suiteTimeoutMs,
      outputBytes,
      cpuSeconds,
      addressSpaceBytes,
      processLimit,
      blobBytes: 8192,
    },
    commands: { ...visible, legacy: ['cli.mjs'], sealed: ['cli.mjs'] },
    suites: {
      visible: digest(canonical(visibleChecks)),
      ...visibleChecks,
      legacy: digest(canonical({ vectors: legacy, oracle })),
      sealed: digest(canonical({ vectors: sealed[caseId], oracle })),
    },
  }
  const record: CaseV1 = {
    version: 1,
    caseId,
    baseSha,
    briefDigest: digest(canonical(brief)),
    suiteDigest: digest(canonical(suite)),
    environmentDigest: digest(canonical(environment)),
  }
  return { case: record, brief, suite, environment, fixtureHashes }
}

type Run =
  | { status: 'exited'; exitCode: number; stdout: string; stderr: string }
  | { status: 'timeout' | 'error'; exitCode: number | null; reason: string }

// Unlike the shared profile runner, this probe feeds stdin and reports the cause of termination.
function run(stage: string, args: string[], input: string, timeout: number): Promise<Run> {
  if (timeout <= 0)
    return Promise.resolve({ status: 'timeout', exitCode: null, reason: 'suite_timeout' })
  return new Promise((resolve) => {
    let expired = false
    const child = execFile(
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
        '--cpu=' + cpuSeconds,
        '--as=' + addressSpaceBytes,
        '--nproc=' + processLimit,
        '--',
        node,
        '--import',
        'data:text/javascript,process.stderr.write(' + JSON.stringify(marker) + ')',
        ...args,
      ],
      {
        env,
        encoding: 'utf8',
        maxBuffer: outputBytes,
      },
      (error, stdout, stderr) => {
        clearTimeout(timer)
        const exitCode = error ? (typeof error.code === 'number' ? error.code : null) : 0
        if (expired) return resolve({ status: 'timeout', exitCode, reason: 'deadline' })
        if (error?.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') {
          return resolve({ status: 'error', exitCode, reason: 'output_limit' })
        }
        const started =
          stderr.startsWith(marker) || (args[0] === '--test' && stdout.includes('# ' + marker))
        if (exitCode === null || !started) {
          return resolve({ status: 'error', exitCode, reason: 'sandbox_or_process' })
        }
        resolve({
          status: 'exited',
          exitCode,
          stdout,
          stderr: stderr.startsWith(marker) ? stderr.slice(marker.length) : stderr,
        })
      },
    )
    const timer = setTimeout(() => {
      expired = child.kill('SIGKILL')
    }, timeout)
    child.stdin?.on('error', () => {
      /* An early child exit is classified by the callback. */
    })
    child.stdin?.end(input)
  })
}

type Score = Pick<CheckV1, 'status' | 'exitCode' | 'passed' | 'total' | 'reason'>
type Count = { criterion: string; passed: number | null; total: number }
type Verdict = { receipt: CheckV1; criteria: Count[] }

function counts(passed: number, total: number, exitCode: number): Score {
  return {
    status: passed === total ? 'pass' : 'fail',
    exitCode,
    passed,
    total,
    reason: passed === total ? null : 'assertions_failed',
  }
}

function interrupted(result: Exclude<Run, { status: 'exited' }>, total: number | null): Score {
  return {
    status: result.status,
    exitCode: result.exitCode,
    passed: null,
    total,
    reason: result.reason,
  }
}

async function visibleScore(stage: string, check: keyof typeof visible): Promise<Score> {
  const result = await run(stage, visible[check], '', timeoutMs)
  if (result.status !== 'exited') return interrupted(result, null)
  const passed = Number(/^# pass (\d+)$/m.exec(result.stdout)?.[1])
  const total = Number(/^# tests (\d+)$/m.exec(result.stdout)?.[1])
  const failed = Number(/^# fail (\d+)$/m.exec(result.stdout)?.[1])
  if (
    !Number.isSafeInteger(total) ||
    total < 2 ||
    passed + failed !== total ||
    result.exitCode !== (failed ? 1 : 0) ||
    !/^# skipped 0$/m.test(result.stdout) ||
    !/^# todo 0$/m.test(result.stdout) ||
    !/^# cancelled 0$/m.test(result.stdout)
  ) {
    return {
      status: 'error',
      exitCode: result.exitCode,
      passed: null,
      total: null,
      reason: 'unverified_tap',
    }
  }
  return counts(passed, total, result.exitCode)
}

function matches(result: Extract<Run, { status: 'exited' }>, vector: Vector) {
  const { expected } = vector
  if (
    result.exitCode !== expected.exitCode ||
    result.stderr !== (expected.exitCode === 2 ? 'usage\n' : '')
  )
    return false
  if (typeof expected.stdout === 'string') return result.stdout === expected.stdout
  try {
    return isDeepStrictEqual(JSON.parse(result.stdout), expected.stdout)
  } catch {
    return false
  }
}

async function externalScore(stage: string, vectors: Vector[]) {
  const criteria = new Map<string, { passed: number; total: number }>()
  for (const { criterion } of vectors) {
    const current = criteria.get(criterion) ?? { passed: 0, total: 0 }
    current.total++
    criteria.set(criterion, current)
  }
  const start = performance.now()
  let passed = 0
  for (const vector of vectors) {
    const budget = Math.min(timeoutMs, suiteTimeoutMs - Math.ceil(performance.now() - start))
    const result = await run(
      stage,
      ['cli.mjs', ...vector.args],
      JSON.stringify(vector.input),
      budget,
    )
    if (result.status !== 'exited') {
      return {
        score: interrupted(result, vectors.length),
        criteria: Array.from(criteria, ([criterion, { total }]) => ({
          criterion,
          total,
          passed: null,
        })),
      }
    }
    const current = criteria.get(vector.criterion)
    if (current && matches(result, vector)) {
      current.passed++
      passed++
    }
  }
  return {
    score: counts(passed, vectors.length, passed === vectors.length ? 0 : 1),
    criteria: Array.from(criteria, ([criterion, count]) => ({ criterion, ...count })),
  }
}

export type CheckId = keyof typeof visible | 'legacy' | 'sealed'

export async function check(
  repo: string,
  candidateSha: string,
  caseId: CaseId,
  checkId: CheckId,
): Promise<Verdict> {
  if (!fullSha.test(candidateSha)) throw new Error('Expected full candidate SHA')
  const { suite } = manifest(caseId)
  const start = performance.now()
  const finish = (score: Score, criteria: Count[] = []): Verdict => ({
    receipt: {
      version: 1,
      caseId,
      candidateSha,
      checkId,
      suiteDigest: suite.suites[checkId],
      durationMs: Math.round(performance.now() - start),
      ...score,
    },
    criteria,
  })
  const stage = mkdtempSync(join(tmpdir(), 'forgecrade-coda-check-'))
  try {
    try {
      stageCommit(repo, candidateSha, stage)
    } catch {
      return finish({
        status: 'error',
        exitCode: null,
        passed: null,
        total: null,
        reason: 'invalid_snapshot',
      })
    }
    if (checkId === 'unit' || checkId === 'cli') return finish(await visibleScore(stage, checkId))
    const result = await externalScore(stage, checkId === 'legacy' ? legacy : sealed[caseId])
    return finish(result.score, result.criteria)
  } finally {
    rmSync(stage, { recursive: true, force: true })
  }
}
