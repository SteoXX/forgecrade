import { randomUUID } from 'node:crypto'
import { closeSync, mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import {
  AttemptV1,
  CheckV1,
  type ExecutionEvent,
  type ExecutionReason,
  type ExecutionTapeV1,
  type PlanV1,
  type PreviewKey,
} from '@forgecrade/contracts'
import { PreviewError, previewDigest, previewJson } from '@forgecrade/domain'
import { directory, tryAcquireDirectory, tryAcquireHostQa } from '@forgecrade/runtime'
import type { PreviewJournal } from '@forgecrade/store'
import { DagCollision, DagGit, type GitEvidence } from './dag-git.js'
import type { PreviewProjects } from './preview.js'
import { WorkGitError } from './work-git.js'

type Node = PlanV1['nodes'][number]
type Reservation = Extract<ExecutionEvent, { kind: 'reserve' }>
type Authorization = Extract<ExecutionEvent, { kind: 'authorize' }>
type Failure = Exclude<ExecutionReason, 'completed'>
type Records = Pick<PreviewJournal, 'lookup' | 'execution' | 'executionChange'>
export type ExecutionInput = NonNullable<ReturnType<Records['lookup']>>['intent']

export interface DagProfile {
  validate(intent: ExecutionInput): void
  seed(repo: string, signal: AbortSignal, guard: () => Promise<void>): Promise<string>
  aggregateChecks: readonly string[]
  timeout(id: string): number
  check(
    repo: DagGit,
    sha: string,
    id: string,
    signal: AbortSignal,
    guard: () => Promise<void>,
    lockFd: number,
  ): Promise<unknown>
  verifyQa(
    repo: string,
    sha: string,
    receipts: CheckV1[],
    signal: AbortSignal,
    allowFailure?: boolean,
  ): Promise<ReadonlyMap<string, Buffer>>
}

class Halt extends Error {
  constructor(readonly reason: Failure) {
    super(reason)
  }
}

type Clock = { now: () => number }
const systemClock: Clock = { now: () => Date.now() }

function failureReason(error: unknown, signal?: AbortSignal): Failure {
  if (error instanceof Halt) return error.reason
  if (error instanceof DagCollision) return 'collision'
  if (
    error instanceof PreviewError &&
    (error.reason === 'base_drift' ||
      error.reason === 'revision_conflict' ||
      error.reason === 'budget')
  )
    return error.reason
  if (
    signal?.aborted &&
    signal.reason instanceof Halt &&
    ((error instanceof Error && error.name === 'AbortError') ||
      (error instanceof WorkGitError && error.exit === 'ABORT_ERR'))
  )
    return signal.reason.reason
  return 'unknown_result'
}

function owns(history: ExecutionEvent[], grant: Authorization) {
  const recorded = history[0]
  if (
    recorded?.kind !== 'authorize' ||
    recorded.owner !== grant.owner ||
    recorded.operatorDigest !== grant.operatorDigest ||
    recorded.planDigest !== grant.planDigest ||
    recorded.expiresAt !== grant.expiresAt ||
    history.at(-1)?.kind === 'finish'
  )
    throw new PreviewError('execution_busy')
}

function finishDag(
  journal: Records,
  key: PreviewKey,
  grant: Authorization,
  clock: Clock,
  candidate: string | null,
  failure: Failure = 'unknown_result',
) {
  if (candidate) {
    try {
      const events = journal.executionChange(
        key,
        (history) => {
          owns(history, grant)
          const at = clock.now()
          if (history.some(({ kind }) => kind === 'stop')) throw new Halt('stopped')
          if (at >= grant.expiresAt) throw new Halt('deadline')
          return { kind: 'finish', at, reason: 'completed', candidate }
        },
        grant.planDigest,
      )
      return executionResult(key, events)
    } catch (error) {
      failure = failureReason(error)
    }
  }
  const events = journal.executionChange(key, (history) => {
    owns(history, grant)
    const stopped = failure !== 'unknown_result' && history.some(({ kind }) => kind === 'stop')
    return {
      kind: 'finish',
      at: clock.now(),
      reason: stopped ? 'stopped' : failure,
      candidate: null,
    }
  })
  return executionResult(key, events)
}

export function workspace(state: string, key: PreviewKey) {
  return join(state, 'dag-' + previewDigest(previewJson(key)))
}

export function executionResult(key: PreviewKey, events: ExecutionEvent[]) {
  const grant = events[0]
  if (grant?.kind !== 'authorize') throw new PreviewError('execution_unavailable')
  const last = events.at(-1)
  const finish = last?.kind === 'finish' ? last : undefined
  return {
    version: 1,
    kind: 'result',
    ...key,
    planDigest: grant.planDigest,
    status: finish
      ? (
          {
            completed: 'qa_passed',
            stopped: 'stopped',
            deadline: 'paused',
            budget: 'paused',
            base_drift: 'paused',
            revision_conflict: 'paused',
            workspace: 'paused',
            collision: 'paused',
            peer_mismatch: 'failed',
            check_failed: 'failed',
            unknown_result: 'paused',
          } as const
        )[finish.reason]
      : events.some(({ kind }) => kind === 'stop')
        ? 'stopping'
        : 'running',
    reason: finish?.reason ?? null,
    candidateSha: finish?.candidate ?? null,
    events: events.map((event, index) => ({ sequence: index + 1, ...event })),
  }
}

export function stopDag(journal: Records, key: PreviewKey, clock: Clock = systemClock) {
  const events = journal.executionChange(key, (history) =>
    history.length && !history.some(({ kind }) => kind === 'stop' || kind === 'finish')
      ? { kind: 'stop', at: clock.now() }
      : undefined,
  )
  return executionResult(key, events)
}

export async function reconcileDag(
  journal: Records,
  state: string,
  key: PreviewKey,
  recovery?: { projects: PreviewProjects; profile: (caseId: string) => DagProfile },
  clock: Clock = systemClock,
) {
  const fd = tryAcquireDirectory(state)
  if (fd === null) return executionResult(key, journal.execution(key))
  try {
    const history = journal.execution(key)
    const grant = history[0]
    if (grant?.kind !== 'authorize' || history.at(-1)?.kind === 'finish')
      return executionResult(key, history)
    const qa = history.find((event) => event.kind === 'reserve' && event.role === 'aggregate')
    if (qa?.kind !== 'reserve') return finishDag(journal, key, grant, clock, null)
    const settled = history.some(
      (event) => event.kind === 'settle' && event.attemptId === qa.attemptId && event.passed,
    )
    const commit = history.find(
      (event) => event.kind === 'commit' && event.attemptId === qa.attemptId,
    )
    if (!settled || commit?.kind !== 'commit') return finishDag(journal, key, grant, clock, null)
    if (!recovery) throw new PreviewError('repository_unavailable')
    try {
      const { projects, profile } = recovery
      const record = journal.lookup(key)
      if (!record) throw new Halt('unknown_result')
      const port = profile(record.intent.context.case.caseId)
      const receipts = history.flatMap((event) =>
        event.kind === 'check_receipt' && event.attemptId === commit.attemptId ? [event.check] : [],
      )
      if (previewJson(receipts.map(({ checkId }) => checkId)) !== previewJson(port.aggregateChecks))
        throw new Halt('unknown_result')
      const signal = AbortSignal.timeout(10_000)
      const current = async () => {
        await projects.current(record.intent, signal)
      }
      const git = new DagGit(
        workspace(state, key),
        record.intent.context.case.baseSha,
        signal,
        current,
      )
      await current()
      await git.verify({ sha: commit.sha, attemptId: commit.attemptId })
      await port.verifyQa(git.repo, commit.sha, receipts, signal)
      const paths = await git.diff(record.intent.context.case.baseSha, commit.sha)
      if (previewJson(paths) !== previewJson(commit.paths)) throw new Halt('unknown_result')
      await git.verify({ sha: commit.sha, attemptId: commit.attemptId })
      await current()
    } catch (error) {
      return finishDag(journal, key, grant, clock, null, failureReason(error))
    }
    return finishDag(journal, key, grant, clock, commit.sha)
  } finally {
    closeSync(fd)
  }
}

function sameTape(plan: PlanV1, tape: ExecutionTapeV1) {
  if (
    tape.nodes.length !== plan.nodes.length ||
    plan.nodes.some((node) => {
      const row = tape.nodes.find(({ nodeId }) => nodeId === node.id)
      return !row || !samePaths(node.reads, row.reads) || !samePaths(node.writes, row.edits)
    })
  )
    throw new PreviewError('file_scope')
}

function samePaths(allowed: string[], rows: { path: string }[]) {
  return (
    allowed.length === rows.length && allowed.every((path) => rows.some((row) => row.path === path))
  )
}

export async function executeDag(
  journal: Records,
  projects: PreviewProjects,
  state: string,
  key: PreviewKey,
  planDigest: string,
  tape: ExecutionTapeV1,
  profile: DagProfile,
  clock: Clock = systemClock,
) {
  const peerDigest = previewDigest(previewJson(tape))
  const existing = () => {
    const events = journal.execution(key)
    const grant = events[0]
    if (!grant) return
    if (grant.kind !== 'authorize') throw new PreviewError('incompatible_replay')
    if (grant.planDigest !== planDigest || grant.peerDigest !== peerDigest)
      throw new PreviewError('digest_mismatch')
    return executionResult(key, events)
  }
  const known = existing()
  if (known) return known
  const fd = tryAcquireDirectory(state)
  if (fd === null) {
    const concurrent = existing()
    if (concurrent) return concurrent
    throw new PreviewError('execution_busy')
  }
  try {
    const previous = existing()
    if (previous) return previous
    const record = journal.lookup(key)
    if (!record) throw new PreviewError('unknown_preview')
    const { intent, outcome, confirmation } = record
    if (outcome?.kind !== 'proposal') throw new PreviewError('revision_conflict')
    if (outcome.planDigest !== planDigest) throw new PreviewError('digest_mismatch')
    if (!confirmation) throw new PreviewError('preview_unconfirmed')
    const plan = outcome.plan
    sameTape(plan, tape)
    profile.validate(intent)
    const timeouts = new Map(intent.manifest.checks.map(({ id, timeoutMs }) => [id, timeoutMs]))
    const authorMs = plan.nodes
      .flatMap(({ checkIds }) => checkIds)
      .reduce((total, id) => total + Math.min(profile.timeout(id), timeouts.get(id) ?? 0), 0)
    const qaMs = profile.aggregateChecks.reduce((total, id) => total + profile.timeout(id), 0)
    if (authorMs + qaMs > plan.limits.executionMs) throw new PreviewError('budget')
    await projects.current(intent, AbortSignal.timeout(5000))

    const started = clock.now()
    const expiresAt = Math.min(started + plan.limits.executionMs, confirmation.at + 900_000)
    if (expiresAt <= started) throw new PreviewError('budget')
    const uid = process.getuid?.()
    if (uid === undefined) throw new PreviewError('execution_unavailable')
    const grant: Authorization = {
      kind: 'authorize',
      at: started,
      owner: randomUUID(),
      operatorDigest: previewDigest(previewJson({ uid, scope: projects.scope })),
      planDigest,
      peerDigest,
      expiresAt,
      aggregateChecks: [...profile.aggregateChecks],
    }
    journal.executionChange(key, () => grant, planDigest)
    const root = workspace(state, key)
    const runner = new DagExecution(
      journal,
      projects,
      intent,
      key,
      plan,
      grant,
      root,
      profile,
      clock,
    )
    return await runner.run(tape)
  } finally {
    closeSync(fd)
  }
}

class DagExecution {
  private readonly abort = new AbortController()
  private readonly signal = this.abort.signal
  private readonly git: DagGit
  private readonly completed = new Map<string, GitEvidence>()

  constructor(
    private readonly journal: Records,
    private readonly projects: PreviewProjects,
    private readonly intent: ExecutionInput,
    private readonly key: PreviewKey,
    private readonly plan: PlanV1,
    private readonly grant: Authorization,
    private readonly root: string,
    private readonly profile: DagProfile,
    private readonly clock: Clock,
  ) {
    this.git = new DagGit(root, plan.case.baseSha, this.signal, () => this.guard())
  }

  private active(history: ExecutionEvent[], effect: boolean) {
    owns(history, this.grant)
    if (effect && history.some(({ kind }) => kind === 'stop')) throw new Halt('stopped')
    if (effect) {
      this.signal.throwIfAborted()
      if (this.clock.now() >= this.grant.expiresAt) throw new Halt('deadline')
    }
  }

  private record(event: ExecutionEvent, effect = false) {
    return this.journal.executionChange(
      this.key,
      (history) => {
        this.active(history, effect)
        return event
      },
      effect ? this.grant.planDigest : undefined,
    )
  }

  private async guard() {
    this.signal.throwIfAborted()
    this.active(this.journal.execution(this.key, this.grant.planDigest), true)
    try {
      await this.projects.current(this.intent, this.signal)
    } finally {
      this.signal.throwIfAborted()
    }
    this.active(this.journal.execution(this.key, this.grant.planDigest), true)
  }

  private async reserve(role: Reservation['role'], nodeId: string, parents: GitEvidence[] = []) {
    await this.guard()
    const attemptId = randomUUID()
    const parentShas = parents.map(({ sha }) => sha)
    this.record(
      { kind: 'reserve', at: this.clock.now(), role, nodeId, attemptId, parentShas },
      true,
    )
    return { attemptId, parentShas }
  }

  private async checks(attemptId: string, sha: string, ids: readonly string[]) {
    for (const id of ids) {
      // Only QA holds the shared lock. Revalidate after the wait before launching
      // any sandbox process, and retain the lock until the runner has reaped it.
      let fd: number | null = null
      while (fd === null) {
        this.signal.throwIfAborted()
        fd = tryAcquireHostQa(this.signal)
        if (fd === null) await delay(50, undefined, { signal: this.signal })
      }
      try {
        await this.guard()
        this.record(
          { kind: 'check_intent', at: this.clock.now(), attemptId, checkId: id, sha },
          true,
        )
        const bound = this.intent.manifest.checks.find((entry) => entry.id === id)?.timeoutMs
        const timeout = Math.min(this.profile.timeout(id), bound ?? Infinity)
        const signal = AbortSignal.any([this.signal, AbortSignal.timeout(timeout)])
        const receipt = CheckV1.parse(
          await this.profile.check(
            this.git,
            sha,
            id,
            signal,
            async () => {
              await this.git.verify({ attemptId, sha })
              await this.guard()
            },
            fd,
          ),
        )
        if (
          receipt.checkId !== id ||
          receipt.candidateSha !== sha ||
          receipt.caseId !== this.plan.case.caseId
        )
          throw new Halt('unknown_result')
        this.record({ kind: 'check_receipt', at: this.clock.now(), attemptId, check: receipt })
        if (receipt.status !== 'pass') return false
      } finally {
        closeSync(fd)
      }
    }
    return true
  }

  private async author(node: Node, response: ExecutionTapeV1['nodes'][number]) {
    const parents = node.needs.map((id) => {
      const result = this.completed.get(id)
      if (!result) throw new Halt('unknown_result')
      return result
    })
    const { attemptId, parentShas } = await this.reserve('author', node.id, parents)
    try {
      await this.writeAuthor(node, response, parents, attemptId, parentShas)
    } catch (error) {
      const reason = failureReason(error, this.signal)
      this.record({ kind: 'attempt_failure', at: this.clock.now(), attemptId, reason })
      throw new Halt(reason)
    }
  }

  private async writeAuthor(
    node: Node,
    response: ExecutionTapeV1['nodes'][number],
    parents: GitEvidence[],
    attemptId: string,
    parentShas: string[],
  ) {
    const inputSha = await this.git.input(parents)
    const paths = [...new Set([...node.reads, ...node.writes])]
    const files = await Promise.all(
      paths.map(async (path) => ({
        path,
        digest: previewDigest(await this.git.read(inputSha, path)),
      })),
    )
    const contextDigest = previewDigest(
      previewJson({
        key: this.key,
        attemptId,
        node,
        inputSha,
        parentShas,
        files,
        planDigest: this.grant.planDigest,
        peerDigest: this.grant.peerDigest,
      }),
    )
    const attempt = AttemptV1.parse({
      version: 1,
      ...this.key,
      nodeId: node.id,
      attemptId,
      inputSha,
      parentShas,
      contextDigest,
      runtime: 'offline-file-v1',
      status: 'dispatched',
    })
    await this.guard()
    this.record({ kind: 'dispatch', at: this.clock.now(), attempt }, true)
    const path = await this.git.checkout(attempt)
    // The file peer consumes only the immutable request and recorded file
    // assertions. Its reply is bound to this dispatch, including both parents.
    const reply = filePeer(attempt, files, response)
    const { edits, ...binding } = reply
    await this.guard()
    this.record(
      {
        kind: 'peer_receipt',
        at: this.clock.now(),
        ...binding,
        replyDigest: previewDigest(previewJson(reply)),
      },
      true,
    )
    const result = await this.git.write(attempt, path, edits)
    this.record({ kind: 'commit', at: this.clock.now(), attemptId, ...result })
    const passed = await this.checks(attemptId, result.sha, node.checkIds)
    this.record({ kind: 'settle', at: this.clock.now(), attemptId, passed })
    if (!passed) {
      this.signal.throwIfAborted()
      throw new Halt('check_failed')
    }
    this.completed.set(node.id, { sha: result.sha, attemptId })
  }

  private async graph(tape: ExecutionTapeV1) {
    // At most three nodes. Process each ready set in plan order, sharing the
    // author budget across the set. A failed wave prevents any new dispatch.
    while (this.completed.size < this.plan.nodes.length) {
      const ready = this.plan.nodes
        .filter(
          ({ id, needs }) =>
            !this.completed.has(id) && needs.every((parent) => this.completed.has(parent)),
        )
        .slice(0, this.plan.limits.maxAuthors)
      if (!ready.length) throw new Halt('unknown_result')
      const results = await Promise.allSettled(
        ready.map(async (node) => {
          const response = tape.nodes.find(({ nodeId }) => nodeId === node.id)
          if (!response) throw new Halt('peer_mismatch')
          await this.author(node, response)
        }),
      )
      const failures = results.flatMap((result) =>
        result.status === 'rejected' ? [failureReason(result.reason, this.signal)] : [],
      )
      // Prioritize uncertainty even when a sibling's failure was already proven.
      const priority: Failure[] = [
        'unknown_result',
        'stopped',
        'deadline',
        'revision_conflict',
        'base_drift',
        'budget',
        'collision',
        'workspace',
        'peer_mismatch',
        'check_failed',
      ]
      const failed = priority.find((reason) => failures.includes(reason))
      if (failed) throw new Halt(failed)
    }
    const dependencies = new Set(this.plan.nodes.flatMap(({ needs }) => needs))
    const parents = this.plan.nodes
      .filter(({ id }) => !dependencies.has(id))
      .map(({ id }) => {
        const result = this.completed.get(id)
        if (!result) throw new Halt('unknown_result')
        return result
      })
    const { attemptId } = await this.reserve('aggregate', 'qa', parents)
    const sha = await this.git.input(parents)
    const paths = await this.git.diff(this.plan.case.baseSha, sha)
    const allowed = new Set(this.plan.nodes.flatMap(({ writes }) => writes))
    if (paths.some((name) => !allowed.has(name))) throw new Halt('workspace')
    await this.git.keep(attemptId, sha)
    this.record({ kind: 'commit', at: this.clock.now(), attemptId, sha, paths })
    const passed = await this.checks(attemptId, sha, this.profile.aggregateChecks)
    this.record({ kind: 'settle', at: this.clock.now(), attemptId, passed })
    if (!passed) {
      this.signal.throwIfAborted()
      throw new Halt('check_failed')
    }
    await this.git.verify({ attemptId, sha })
    await this.guard()
    return sha
  }

  async run(tape: ExecutionTapeV1) {
    const timer = setTimeout(
      () => this.abort.abort(new Halt('deadline')),
      this.grant.expiresAt - this.clock.now(),
    )
    const poll = setInterval(() => {
      try {
        this.active(this.journal.execution(this.key), true)
      } catch (error) {
        this.abort.abort(error instanceof Halt ? error : new Halt('unknown_result'))
      }
    }, 50)
    let candidate: string | null = null
    let failure: Failure = 'unknown_result'
    try {
      const { attemptId } = await this.reserve('setup', 'workspace')
      await this.guard()
      mkdirSync(this.root, { mode: 0o700 })
      await this.guard()
      const sha = await this.profile.seed(join(directory(this.root), 'repo'), this.signal, () =>
        this.guard(),
      )
      if (sha !== this.plan.case.baseSha) throw new Halt('workspace')
      this.record({ kind: 'commit', at: this.clock.now(), attemptId, sha, paths: [] })
      candidate = await this.graph(tape)
    } catch (error) {
      failure = failureReason(error, this.signal)
    } finally {
      clearTimeout(timer)
      clearInterval(poll)
    }
    return finishDag(this.journal, this.key, this.grant, this.clock, candidate, failure)
  }
}

function filePeer(
  { attemptId, parentShas, inputSha, contextDigest }: AttemptV1,
  files: { path: string; digest: string }[],
  response: ExecutionTapeV1['nodes'][number],
) {
  const observed = new Map(files.map(({ path, digest }) => [path, digest]))
  if (
    response.reads.some(({ path, digest }) => observed.get(path) !== digest) ||
    response.edits.some(({ path, before }) => observed.get(path) !== before)
  )
    throw new Halt('peer_mismatch')
  return { attemptId, parentShas, inputSha, contextDigest, edits: response.edits }
}
