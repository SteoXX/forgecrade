import { execFileSync } from 'node:child_process'
import { isDeepStrictEqual } from 'node:util'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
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
  gitReadTimeoutMs,
  graphLimits,
  prlimit,
  sandboxResources,
  metadataEntryLimit,
  outputBytes,
  runSandbox,
  scriptDigest,
  readCommit,
  visible,
  type CaseId,
  type CaseV1,
  type CheckOutcome,
  type CheckV1,
} from './fixture.js'

const timeoutMs = 2000
const suiteTimeoutMs = 8000
const marker = 'coda-node-started\n'
export const sandboxNode = '/runtime/node'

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

function binaryVersion(path: string) {
  try {
    return execFileSync(path, ['--version'], {
      env,
      encoding: 'utf8',
      timeout: 5000,
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim()
  } catch {
    return null
  }
}

function inspectEnvironment() {
  return {
    arch: process.arch,
    platform: process.platform,
    launcherNode: process.version,
    node: process.version,
    git: git('.', '--version'),
    bubblewrap: binaryVersion('/usr/bin/bwrap'),
    prlimit: binaryVersion('/usr/bin/prlimit'),
    sandbox: 'private namespaces; read-only /usr, /runtime/node and /check; no host environment',
  }
}

let environment: ReturnType<typeof inspectEnvironment> | undefined

const oracle = scriptDigest(import.meta.url)

function visibleDigest(checkId: keyof typeof visible, hash: (file: string) => string | undefined) {
  const command = visible[checkId]
  return digest(canonical({ files: command.slice(1).map(hash), command, oracle }))
}

export function manifest(caseId: CaseId) {
  environment ??= inspectEnvironment()
  const observed = environment
  const brief = briefs[caseId]
  const visibleChecks = {
    unit: visibleDigest('unit', (file) => fixtureHashes[file]),
    cli: visibleDigest('cli', (file) => fixtureHashes[file]),
  }
  const suite = {
    files,
    limits: {
      timeoutMs,
      suiteTimeoutMs,
      gitReadTimeoutMs,
      metadataEntryLimit,
      outputBytes,
      ...sandboxResources,
      graph: graphLimits,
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
    environmentDigest: digest(canonical(observed)),
  }
  return { case: record, brief, suite, environment: observed, fixtureHashes }
}

type Stopped =
  | Pick<Extract<CheckOutcome, { status: 'timeout' }>, 'status' | 'exitCode' | 'reason'>
  | Pick<Extract<CheckOutcome, { status: 'error' }>, 'status' | 'exitCode' | 'reason'>

type Run = { status: 'exited'; exitCode: number; stdout: string; stderr: string } | Stopped

// Unlike the shared profile runner, this probe feeds stdin and reports the cause of termination.
async function run(
  stage: string,
  args: string[],
  input: string,
  timeout: number,
  signal?: AbortSignal,
  lockFd?: number,
): Promise<Run> {
  if (signal?.aborted) return { status: 'error', exitCode: null, reason: 'aborted' }
  if (timeout <= 0) return { status: 'timeout', exitCode: null, reason: 'suite_timeout' }
  const deadline = AbortSignal.timeout(timeout)
  const budget = signal ? AbortSignal.any([signal, deadline]) : deadline
  const result = await runSandbox(
    [
      '--proc',
      '/proc',
      '--ro-bind',
      stage,
      '/check',
      '--chdir',
      '/check',
      '--ro-bind',
      process.execPath,
      sandboxNode,
      ...prlimit,
      sandboxNode,
      '--import',
      'data:text/javascript,process.stderr.write(' + JSON.stringify(marker) + ')',
      ...args,
    ],
    input,
    budget,
    { lockFd },
  )
  if (result.stopped === 'aborted') {
    return budget.reason === deadline.reason
      ? { status: 'timeout', exitCode: null, reason: 'deadline' }
      : { status: 'error', exitCode: null, reason: 'aborted' }
  }
  if (result.stopped === 'output_limit') {
    return { status: 'error', exitCode: result.code, reason: 'output_limit' }
  }
  const stdout = result.stdout.toString('utf8')
  const stderr = result.stderr.toString('utf8')
  const started =
    stderr.startsWith(marker) || (args[0] === '--test' && stdout.includes('# ' + marker))
  if (result.code === null || result.stopped || !started) {
    return { status: 'error', exitCode: result.code, reason: 'sandbox_or_process' }
  }
  return {
    status: 'exited',
    exitCode: result.code,
    stdout,
    stderr: stderr.startsWith(marker) ? stderr.slice(marker.length) : stderr,
  }
}

type Count = { criterion: string; passed: number | null; total: number; completed: number }
type Verdict = { receipt: CheckV1; criteria: Count[] }

function counts(passed: number, total: number): CheckOutcome {
  return passed === total
    ? { status: 'pass', exitCode: 0, passed, total, reason: null }
    : { status: 'fail', exitCode: 1, passed, total, reason: 'assertions_failed' }
}

async function visibleScore(
  stage: string,
  check: keyof typeof visible,
  signal?: AbortSignal,
  lockFd?: number,
): Promise<CheckOutcome> {
  const result = await run(stage, visible[check], '', timeoutMs, signal, lockFd)
  if (result.status !== 'exited') return { ...result, passed: null, total: null }
  return visibleOutcome(result.stdout, result.exitCode)
}

export function visibleOutcome(stdout: string, exitCode: number): CheckOutcome {
  // The pinned TAP reporter prefixes test diagnostics with "# ". Its root
  // plan and complete summary follow the test output at the end of the stream.
  const footer =
    /^1\.\.(\d+)\n# tests (\d+)\n# suites (\d+)\n# pass (\d+)\n# fail (\d+)\n# cancelled (\d+)\n# skipped (\d+)\n# todo (\d+)\n# duration_ms \d+(?:\.\d+)?\n(?![\s\S])/m.exec(
      stdout,
    )
  const plan = Number(footer?.[1])
  const total = Number(footer?.[2])
  const suites = Number(footer?.[3])
  const passed = Number(footer?.[4])
  const failed = Number(footer?.[5])
  if (
    !stdout.startsWith('TAP version 13\n') ||
    ![plan, total, suites, passed, failed].every(Number.isSafeInteger) ||
    plan < 1 ||
    plan > total + suites ||
    total < 2 ||
    passed + failed !== total ||
    exitCode !== (failed ? 1 : 0) ||
    footer?.[6] !== '0' ||
    footer?.[7] !== '0' ||
    footer?.[8] !== '0'
  ) {
    return {
      status: 'error',
      exitCode: exitCode,
      passed: null,
      total: null,
      reason: 'unverified_tap',
    }
  }
  return counts(passed, total)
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

async function externalScore(
  stage: string,
  vectors: Vector[],
  signal?: AbortSignal,
  beforeLaunch?: () => Promise<void>,
  lockFd?: number,
) {
  const criteria = new Map<string, Omit<Count, 'criterion'>>()
  for (const { criterion } of vectors) {
    const current = criteria.get(criterion) ?? { passed: null, total: 0, completed: 0 }
    current.total++
    criteria.set(criterion, current)
  }
  const tally = (score: CheckOutcome) => ({
    score,
    criteria: Array.from(criteria, ([criterion, count]) => ({ criterion, ...count })),
  })
  const start = performance.now()
  let passed = 0
  let completed = 0
  for (const vector of vectors) {
    await beforeLaunch?.()
    const budget = Math.min(timeoutMs, suiteTimeoutMs - Math.ceil(performance.now() - start))
    const result = await run(
      stage,
      ['cli.mjs', ...vector.args],
      JSON.stringify(vector.input),
      budget,
      signal,
      lockFd,
    )
    if (result.status !== 'exited') {
      return tally({ ...result, passed: completed ? passed : null, total: vectors.length })
    }
    const current = criteria.get(vector.criterion)
    if (!current) throw new Error('Unexpected criterion')
    const hit = Number(matches(result, vector))
    current.completed++
    current.passed = (current.passed ?? 0) + hit
    completed++
    passed += hit
  }
  return tally(counts(passed, vectors.length))
}

export type CheckId = keyof typeof visible | 'legacy' | 'sealed'

export function expectedSuiteDigest(
  caseId: CaseId,
  checkId: CheckId,
  hash: (file: string) => string | undefined,
) {
  return checkId === 'unit' || checkId === 'cli'
    ? visibleDigest(checkId, hash)
    : manifest(caseId).suite.suites[checkId]
}

export async function check(
  repo: string,
  candidateSha: string,
  caseId: CaseId,
  checkId: CheckId,
  signal?: AbortSignal,
  beforeLaunch?: () => Promise<void>,
  lockFd?: number,
): Promise<Verdict> {
  if (!fullSha.test(candidateSha)) throw new Error('Expected full candidate SHA')
  const { suite } = manifest(caseId)
  const visibleCheck = checkId === 'unit' || checkId === 'cli'
  // Before staging, no candidate test bytes have been observed.
  let suiteDigest = visibleCheck
    ? digest(canonical({ files: null, command: visible[checkId], oracle }))
    : suite.suites[checkId]
  const start = performance.now()
  const finish = (score: CheckOutcome, criteria: Count[] = []): Verdict => ({
    receipt: {
      version: 1,
      caseId,
      candidateSha,
      checkId,
      suiteDigest,
      durationMs: score.status === 'skipped' ? null : Math.round(performance.now() - start),
      ...score,
    },
    criteria,
  })
  if (signal?.aborted) {
    return finish({
      status: 'skipped',
      exitCode: null,
      passed: null,
      total: null,
      reason: 'aborted',
    })
  }
  let snapshot: Awaited<ReturnType<typeof readCommit>>
  const deadline = AbortSignal.timeout(gitReadTimeoutMs)
  const readSignal = signal ? AbortSignal.any([signal, deadline]) : deadline
  const noCounts = { exitCode: null, passed: null, total: null }
  try {
    snapshot = await readCommit(repo, candidateSha, readSignal, lockFd)
    readSignal.throwIfAborted()
  } catch {
    if (signal?.aborted) return finish({ status: 'error', ...noCounts, reason: 'aborted' })
    if (deadline.aborted)
      return finish({ status: 'timeout', ...noCounts, reason: 'snapshot_timeout' })
    return finish({ status: 'error', ...noCounts, reason: 'invalid_snapshot' })
  }
  let stage: string | undefined
  async function checkStage(): Promise<{ score: CheckOutcome; criteria?: Count[] }> {
    try {
      stage = mkdtempSync(join(tmpdir(), 'forgecrade-coda-check-'))
      const tests = visibleCheck ? visible[checkId].slice(1) : []
      for (const [file, body] of snapshot) {
        if (file.startsWith('test/') && !tests.includes(file)) continue
        const target = join(stage, file)
        mkdirSync(dirname(target), { recursive: true })
        writeFileSync(target, body)
      }
      if (visibleCheck) {
        const ready = stage
        suiteDigest = visibleDigest(checkId, (file) => digest(readFileSync(join(ready, file))))
      }
    } catch {
      return { score: { status: 'error', ...noCounts, reason: 'staging_io' } }
    }
    if (visibleCheck) {
      await beforeLaunch?.()
      return { score: await visibleScore(stage, checkId, signal, lockFd) }
    }
    return externalScore(
      stage,
      checkId === 'legacy' ? legacy : sealed[caseId],
      signal,
      beforeLaunch,
      lockFd,
    )
  }
  let result: Awaited<ReturnType<typeof checkStage>>
  let cleanupFailed = false
  try {
    result = await checkStage()
  } finally {
    try {
      if (stage) rmSync(stage, { recursive: true, force: true })
    } catch {
      cleanupFailed = true
    }
  }
  const score: CheckOutcome = cleanupFailed
    ? { ...result.score, status: 'error', reason: 'cleanup_io' }
    : result.score
  return finish(score, result.criteria)
}
