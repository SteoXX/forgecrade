import { execFileSync } from 'node:child_process'
import { lstatSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'

const repo = '/fixture/repo'
const intentFile = '/fixture/intent.json'
const branch = 'factory/m0/task'
const artifactText = 'forgecrade · synthetic M0 fixture\n'

function cli(...args: string[]): string {
  return execFileSync('/runtime/t3', [...args, '--base-dir', '/fixture/state'], {
    cwd: repo,
    stdio: ['ignore', 'pipe', 'pipe'],
    encoding: 'utf8',
    timeout: 15_000,
  })
}

function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', ['-C', cwd, ...args], {
    encoding: 'utf8',
    timeout: 5_000,
  }).trim()
}

function json(input: string): unknown {
  return JSON.parse(input)
}

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function object(value: unknown): Record<string, unknown> {
  if (!isObject(value)) {
    throw new Error('Expected a JSON object')
  }
  return value
}

function field(obj: Record<string, unknown>, key: string): string {
  const value = obj[key]
  if (typeof value !== 'string' || value.length === 0) {
    throw new Error(`Invalid snapshot field ${key}`)
  }
  return value
}

function validateBase(base: string): string {
  if (!/^[a-f0-9]{40}$/.test(base)) throw new Error('Invalid fixture base SHA')
  return base
}

function title(base: string): string {
  return `forgecrade M0 ${base}`
}

export function startFixture(): void {
  if (realpathSync(repo) !== repo) throw new Error('Unexpected canonical fixture path')
  const base = validateBase(git(repo, 'rev-parse', 'HEAD'))
  // An existing intention may already have reached T3. Never launch it again.
  writeFileSync(intentFile, JSON.stringify({ version: 1, base }), {
    flag: 'wx',
    mode: 0o600,
    flush: true,
  })

  // Exercise an observer disconnect: allow the send once and discard its receipt.
  void cli(
    'thread',
    'start',
    repo,
    'Produce the synthetic M0 fixture evidence.',
    '--provider',
    'codex',
    '--model',
    'gpt-5.2',
    '--worktree',
    base,
    '--branch',
    branch,
    '--title',
    title(base),
    '--json',
  )
}

export function snapshotFixture() {
  const intent = object(json(readFileSync(intentFile, 'utf8')))
  if (intent.version !== 1) throw new Error('Unsupported persisted intention version')
  const base = validateBase(field(intent, 'base'))
  const listed = json(cli('thread', 'list', '--project', repo, '--json'))
  if (!Array.isArray(listed)) throw new Error('Invalid thread listing')

  const entries: unknown[] = listed
  const matches = entries.map(object).filter((entry) => entry.title === title(base))
  const [match, duplicate] = matches
  if (!match || duplicate)
    throw new Error('Uncertain launch outcome. Leave paused without resending.')

  const threadId = field(match, 'threadId')
  if (!/^mcp:[a-f0-9-]{36}$/.test(threadId)) throw new Error('Unexpected fixture thread ID')
  const snapshot = object(json(cli('thread', 'show', threadId, '--json')))
  const thread = object(snapshot.thread)
  const projectId = field(thread, 'projectId')
  const status = field(thread, 'status')
  const listedRunId = field(match, 'latestRunId')
  const runId = field(thread, 'latestRunId')
  if (
    thread.threadId !== threadId ||
    thread.title !== title(base) ||
    match.projectId !== projectId ||
    thread.branch !== branch ||
    thread.providerInstanceId !== 'codex' ||
    runId !== listedRunId
  ) {
    throw new Error('Fixture identity changed or snapshot is inconsistent')
  }

  return {
    base,
    threadId,
    projectId,
    runId,
    status,
    worktree: field(thread, 'worktreePath'),
    runCount: thread.runCount,
    pendingRequestCount: thread.pendingRequestCount,
    error: snapshot.error,
  }
}

export function verifyFixture(state: ReturnType<typeof snapshotFixture>) {
  if (state.status !== 'completed' || state.runCount !== 1 || state.error !== null) {
    throw new Error('Expected one completed T3 run with no recorded error')
  }

  const worktree = realpathSync(state.worktree)
  const worktreeCount = git(repo, 'worktree', 'list', '--porcelain').match(/^worktree /gm)?.length
  if (
    !/^\/fixture\/state\/worktrees\/repo\/factory-m0-task-[a-f0-9]+$/.test(worktree) ||
    worktree !== state.worktree ||
    worktreeCount !== 2 ||
    git(worktree, 'branch', '--show-current') !== branch ||
    git(worktree, 'rev-parse', 'HEAD') !== state.base ||
    git(repo, 'rev-parse', 'HEAD') !== state.base ||
    git(repo, 'status', '--porcelain') !== '' ||
    git(worktree, 'status', '--porcelain') !== '?? evidence.txt'
  ) {
    throw new Error('Fixture Git isolation or base SHA invariant failed')
  }

  const artifact = lstatSync(worktree + '/evidence.txt', { bigint: true })
  if (!artifact.isFile()) throw new Error('Expected a regular fixture file')
  const invocations = readFileSync('/fixture/provider-attempts.log', 'utf8').trim().split('\n')
  const providerSession = invocations[0]
  if (
    invocations.length !== 1 ||
    !providerSession ||
    !/^[a-f0-9-]{36}$/.test(providerSession) ||
    readFileSync(`${worktree}/evidence.txt`, 'utf8') !== artifactText
  ) {
    throw new Error('Expected one provider turn and one isolated fixture write')
  }
  return {
    ...state,
    providerSession,
    attempts: invocations.length,
    artifactInode: artifact.ino.toString(),
    artifactModifiedNs: artifact.mtimeNs.toString(),
    worktreeCount,
  }
}
