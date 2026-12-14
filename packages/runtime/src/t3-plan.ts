import { checkProvider, ProviderStop } from './provider-stop.js'
import { randomUUID } from 'node:crypto'
import { basename, join } from 'node:path'
import {
  closeSync,
  linkSync,
  renameSync,
  rmSync,
  lstatSync,
  existsSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readFileSync,
  writeFileSync,
} from 'node:fs'
import { setTimeout } from 'node:timers/promises'
import { z } from 'zod'
import {
  CandidateReview,
  PlanTurn,
  parseSuggestion,
  parseMinutesVerdict,
  type Job,
} from '@forgecrade/contracts'
import { same, type Plan } from '@forgecrade/domain'
import { withFixtureLock } from './fixture-lock.js'
import { InvoiceRepository, agentBranch } from './invoice.js'
import { directory, ensure } from './toy.js'

const row = z.object({
  title: z.string(),
  projectId: PlanTurn.shape.projectId,
  threadId: PlanTurn.shape.threadId,
  latestRunId: PlanTurn.shape.runId.nullable(),
})
// A title is only a selector. Reject ambiguous identities even under unrelated titles.
const threadList = z.array(row).transform((rows) => {
  const threads = new Set<string>()
  const owners = new Map<string, string>()
  for (const item of rows) {
    ensure(!threads.has(item.threadId))
    threads.add(item.threadId)
    if (item.latestRunId !== null) {
      ensure(!owners.has(item.latestRunId))
      owners.set(item.latestRunId, item.threadId)
    }
  }
  return { rows, owners }
})
const detail = z.object({
  thread: row.extend({
    branch: z.string().nullable(),
    worktreePath: z.string().nullable(),
    status: z.string(),
    model: z.string(),
    providerInstanceId: z.string(),
    runCount: z.int().nonnegative(),
    pendingRequestCount: z.int().nonnegative(),
  }),
  messages: z.array(
    z.object({
      role: z.enum(['assistant', 'user', 'system']),
      runId: PlanTurn.shape.runId,
      text: z.string(),
    }),
  ),
  error: z.unknown(),
})
export const catalogBase = '067043b33c85fa9af8893f79bed14a6899802221'
export const intent = z.strictObject({
  version: z.literal(1),
  key: z
    .string()
    .regex(
      /^[0-9a-f-]{36}-(net-[12]|tax-[12]|total-[12]|review|minutes|inspect|module|examples|audit|suggest|solo)$/,
    ),
  sha: PlanTurn.shape.inputSha,
  model: z.literal('gpt-6-luna'),
  dispatchVersion: z.literal(2).optional(),
})
type Intent = z.infer<typeof intent>
const preflight = intent.extend({ branch: z.string() })
export const receipt = z.strictObject({
  output: z.string().max(64),
  turn: PlanTurn,
})

const dispatchLease = z.strictObject({ token: z.int().positive(), expiresAt: z.int().positive() })
export interface T3PlanPort {
  cli(
    args: string[],
    signal: AbortSignal,
    authorize?: () => z.infer<typeof dispatchLease>,
  ): Promise<string>
  worktrees: string
  interval(worktree: string): { startedAt: number; completedAt: number }
}

export function durable(path: string, value: unknown, replace = false) {
  // Stage in the same directory. link publishes without overwriting an existing intent.
  const staging = path + '.' + randomUUID() + '.tmp'
  const fd = openSync(staging, 'wx', 0o600)
  try {
    try {
      writeFileSync(fd, JSON.stringify(value))
      fsyncSync(fd)
    } finally {
      closeSync(fd)
    }
    if (replace) renameSync(staging, path)
    else linkSync(staging, path)
  } finally {
    rmSync(staging, { force: true })
  }
  const parent = openSync(join(path, '..'), 'r')
  try {
    fsyncSync(parent)
  } finally {
    closeSync(parent)
  }
}

function receiptBytes(path: string) {
  const info = lstatSync(path)
  ensure(info.isFile() && info.nlink === 1 && info.size <= 4096)
  return readFileSync(path, 'utf8')
}

function taskKey({ task, attempt }: Job) {
  return `${task}-${attempt}`
}

const producers = {
  net: 'A synthetic invoice has four units at 25 cents each. Calculate the net in cents.',
  tax: 'A synthetic invoice applies 22 percent tax to a taxable amount of 100 cents. Calculate the tax in cents.',
  total:
    'Read net.txt and tax.txt from this checkout and add both integers to calculate the total in cents.',
  summary: '',
}

// One public snapshot. This path has no submit callback or persistence effects.
async function readTurn(
  root: string,
  port: T3PlanPort,
  binding: Intent,
  deadline: AbortSignal,
  submit: boolean,
  verifyAgentWorktree: (path: string, branch: string, sha: string) => void,
  onStop?: (error: ProviderStop) => void,
) {
  const title = 'forgecrade ' + binding.key + ' ' + binding.sha
  const branch = agentBranch(binding.key, binding.dispatchVersion)
  const { rows, owners } = threadList.parse(
    JSON.parse(
      await port.cli(['thread', 'list', '--project', join(root, 'repo'), '--json'], deadline),
    ),
  )
  const matches = rows.filter((item) => item.title === title)
  if (!submit && !matches.length) throw new Error('Unconfirmed T3 dispatch')
  ensure(matches.length <= 1)
  const found = matches[0]
  if (found) {
    const { thread, messages, error } = detail.parse(
      JSON.parse(
        await port.cli(['thread', 'show', found.threadId, '--messages', '8', '--json'], deadline),
      ),
    )
    ensure(
      thread.title === title &&
        thread.threadId === found.threadId &&
        thread.projectId === found.projectId &&
        thread.providerInstanceId === 'codex' &&
        thread.model === binding.model &&
        thread.runCount <= 1 &&
        thread.pendingRequestCount === 0,
    )
    // List and detail may straddle the start of a turn. A newly visible run
    // must not already belong to a different thread in this same snapshot.
    if (thread.latestRunId !== null) {
      const owner = owners.get(thread.latestRunId)
      ensure(
        (owner === undefined || owner === found.threadId) &&
          (found.latestRunId === null || found.latestRunId === thread.latestRunId),
      )
    }
    checkProvider(error, onStop)
    if (thread.status === 'completed') {
      ensure(thread.runCount === 1 && thread.branch === branch)
      const runId = PlanTurn.shape.runId.parse(thread.latestRunId)
      const worktreePath = z.string().parse(thread.worktreePath)
      const worktree = PlanTurn.shape.worktree.parse(basename(worktreePath))
      ensure(worktreePath === join(port.worktrees, worktree))
      verifyAgentWorktree(worktreePath, branch, binding.sha)
      const output = messages
        .slice()
        .reverse()
        .find((m) => m.role === 'assistant' && m.runId === runId)
        ?.text.trim()
      const { startedAt, completedAt } = port.interval(worktree)
      ensure(startedAt <= completedAt)
      const result = receipt.parse({
        output,
        turn: {
          projectId: thread.projectId,
          threadId: thread.threadId,
          runId,
          worktree,
          inputSha: binding.sha,
          startedAt,
          completedAt,
        },
      })
      // Never persist arbitrary reviewer prose as a Minutes receipt.
      if (binding.key.endsWith('-inspect') || binding.key.endsWith('-audit'))
        parseMinutesVerdict(result.output, binding.sha)
      if (binding.key.endsWith('-suggest')) parseSuggestion(result.output)
      if (
        binding.key.endsWith('-module') ||
        binding.key.endsWith('-examples') ||
        binding.key.endsWith('-solo')
      )
        ensure(result.output === 'DONE')
      return result
    }
    ensure(['running', 'queued', 'idle', 'starting'].includes(thread.status))
  }

  return undefined
}

export async function observeWorkerTurn(
  root: string,
  port: T3PlanPort,
  binding: Intent,
  signal: AbortSignal,
) {
  intent.parse(binding)
  ensure(binding.dispatchVersion === 2 && /-(module|examples)$/.test(binding.key))
  const path = join(directory(join(root, 't3-receipts')), binding.key)
  const verify = () => {
    ensure(
      same(preflight.parse(JSON.parse(receiptBytes(path + '.preflight'))), {
        ...binding,
        branch: agentBranch(binding.key, 2),
      }),
    )
    ensure(same(intent.parse(JSON.parse(receiptBytes(path + '.intent'))), binding))
  }
  verify()
  const observed = await readTurn(root, port, binding, signal, false, (worktree) => {
    directory(worktree)
  })
  signal.throwIfAborted()
  verify()
  if (observed && existsSync(path + '.receipt'))
    ensure(same(receipt.parse(JSON.parse(receiptBytes(path + '.receipt'))), observed))
  return observed
}

export class T3Turns {
  readonly #receipts: string
  #availability: Promise<Set<string>> | undefined
  constructor(
    private readonly root: string,
    private readonly port: T3PlanPort,
    private readonly lifetime: AbortSignal,
    private readonly verifyAgentWorktree: (path: string, branch: string, sha: string) => void,
  ) {
    this.#receipts = join(root, 't3-receipts')
    mkdirSync(this.#receipts, { mode: 0o700, recursive: true })
    directory(this.#receipts)
  }

  stored(binding: Intent) {
    const path = join(this.#receipts, binding.key)
    ensure(same(intent.parse(JSON.parse(readFileSync(path + '.intent', 'utf8'))), binding))
    const result = receipt.parse(JSON.parse(receiptBytes(path + '.receipt')))
    ensure(result.turn.inputSha === binding.sha)
    this.verifyAgentWorktree(
      join(this.port.worktrees, result.turn.worktree),
      agentBranch(binding.key, binding.dispatchVersion),
      binding.sha,
    )
    return result
  }

  async #verifyProject(title: string) {
    this.#availability ??= (async () => {
      const probe = ['thread', 'list', '--project', join(this.root, 'repo'), '--json']
      const { rows } = threadList.parse(JSON.parse(await this.port.cli(probe, this.lifetime)))
      return new Set(rows.map((r) => r.title))
    })()
    const pending = this.#availability
    try {
      // Share a concurrent probe, never reuse stale absence on recovery.
      ensure(!(await pending).has(title))
    } finally {
      if (this.#availability === pending) this.#availability = undefined
    }
  }

  async result(
    binding: Intent,
    message: string,
    signal: AbortSignal,
    recovering: boolean,
    check?: () => void,
    onStop?: (error: ProviderStop) => void,
  ) {
    intent.parse(binding)
    if (binding.key.endsWith('-solo'))
      ensure(binding.dispatchVersion === 2 && binding.sha === catalogBase)
    const path = join(this.#receipts, binding.key)
    const file = path + '.receipt'
    let incomplete: string | undefined
    if (existsSync(file)) {
      // Legacy direct writes could leave only a JSON prefix. Never turn a broken
      // receipt into permission to dispatch, even if its intent is missing.
      ensure(same(intent.parse(JSON.parse(readFileSync(path + '.intent', 'utf8'))), binding))
      const bytes = receiptBytes(file)
      try {
        JSON.parse(bytes)
      } catch (error) {
        if (!(error instanceof SyntaxError)) throw error
        incomplete = bytes
      }
      if (incomplete === undefined) return this.stored(binding)
    }

    const title = 'forgecrade ' + binding.key + ' ' + binding.sha
    const branch = agentBranch(binding.key, binding.dispatchVersion)
    let submit = false
    // Only a recorded preflight without a dispatch intent permits a first send on recovery.
    if (
      (!recovering || binding.dispatchVersion === 2) &&
      !existsSync(path + '.preflight') &&
      !existsSync(path + '.intent')
    )
      durable(path + '.preflight', { ...binding, branch })
    if (incomplete === undefined && !existsSync(path + '.intent')) {
      ensure(
        same(preflight.parse(JSON.parse(readFileSync(path + '.preflight', 'utf8'))), {
          ...binding,
          branch,
        }),
      )
      await this.#verifyProject(title)
      signal.throwIfAborted()
      check?.()
      const authorize = () => {
        signal.throwIfAborted()
        const lease = dispatchLease.parse(check?.())
        durable(path + '.intent', binding)
        const current = dispatchLease.parse(check?.())
        ensure(current.token === lease.token)
        submit = true
        return current
      }
      await this.port
        .cli(
          [
            'thread',
            'start',
            join(this.root, 'repo'),
            message,
            '--title',
            title,
            '--provider',
            'codex',
            '--model',
            binding.model,
            '--option',
            'reasoningEffort=low',
            '--worktree',
            binding.sha,
            '--branch',
            branch,
            '--json',
          ],
          signal,
          authorize,
        )
        .catch(() => undefined)
      // The public CLI has no deduplication key. The durable intent makes all
      // subsequent attempts observation-only, including a lost launch response.
    }

    ensure(same(intent.parse(JSON.parse(readFileSync(path + '.intent', 'utf8'))), binding))
    const deadline = AbortSignal.any([signal, AbortSignal.timeout(submit ? 150_000 : 15_000)])
    while (!deadline.aborted) {
      const result = await readTurn(
        this.root,
        this.port,
        binding,
        deadline,
        submit,
        this.verifyAgentWorktree,
        onStop,
      )
      if (result) {
        withFixtureLock(
          this.root,
          () => {
            if (!existsSync(file)) durable(file, result, true)
            else if (incomplete !== undefined && receiptBytes(file) === incomplete) {
              ensure(JSON.stringify(result).startsWith(incomplete))
              durable(file, result, true)
            } else ensure(same(this.stored(binding), result))
          },
          deadline,
        )
        return result
      }
      await setTimeout(1000, undefined, { signal: deadline })
    }
    throw new ProviderStop('timeout')
  }
}
export class T3InvoiceRepository extends InvoiceRepository {
  readonly #receipts: string
  readonly #turns: T3Turns

  constructor(
    root: string,
    private readonly port: T3PlanPort,
    private readonly lifetime: AbortSignal,
  ) {
    super(root, lifetime)
    this.#receipts = join(root, 't3-receipts')
    this.#turns = new T3Turns(root, port, lifetime, this.verifyAgentWorktree.bind(this))
  }

  #intent(plan: Plan, key: string, sha: string) {
    return intent.parse({
      version: 1,
      key: plan.seed.run + '-' + key,
      sha,
      model: 'gpt-6-luna',
      ...(plan.seed.dispatchVersion && { dispatchVersion: plan.seed.dispatchVersion }),
    })
  }

  recoverPreparation(plan: Plan, job: Job, check: () => void) {
    if (plan.seed.dispatchVersion !== 2 || this.hasCheckout(job)) return
    const path = join(this.#receipts, plan.seed.run + '-' + taskKey(job))
    ensure(!existsSync(path + '.intent') && !existsSync(path + '.receipt'))
    this.prepare(job, check)
  }
  override async compute(
    plan: Plan,
    job: Job,
    signal?: AbortSignal,
    check?: () => void,
    recovering = false,
  ) {
    const key = taskKey(job)
    const { sha } = this.prepared(job)
    const binding = this.#intent(plan, key, sha)
    ensure(job.task !== 'summary')
    const result = await this.#turns.result(
      binding,
      producers[job.task] +
        ' Do not edit any file. Reply with the integer alone, without units, Markdown or explanation.',
      AbortSignal.any([this.lifetime, ...(signal ? [signal] : [])]),
      recovering,
      check,
    )
    ensure(/^\d{1,3}$/.test(result.output))
    return result.output + '\n'
  }

  override review(plan: Plan, job: Job) {
    const review = super.review(plan, job)
    // Git verifies the exact dependency merge before accepting the commit.
    // The intent supplies the actual base for this job, including that merge.
    const key = taskKey(job)
    const sent = intent.parse(
      JSON.parse(readFileSync(join(this.#receipts, plan.seed.run + '-' + key + '.intent'), 'utf8')),
    )
    ensure(sent.sha === this.reviewedInput(review.sha))
    const result = this.#turns.stored(this.#intent(plan, key, sent.sha))
    return { ...review, turn: result.turn }
  }

  protected override publicationPaths(plan: Plan) {
    const paths = super.publicationPaths(plan)
    for (const review of [...plan.reviews, plan.candidate]) {
      if (!review?.turn) throw new Error('Missing worktree')
      paths.checkouts.push(join(this.port.worktrees, review.turn.worktree))
    }
    return { ...paths, evidence: [this.#receipts] }
  }

  override testedCandidate(plan: Plan) {
    const candidate = super.testedCandidate(plan)
    if (plan.candidate) {
      const observed = this.#turns.stored(this.#intent(plan, 'review', candidate.sha))
      ensure(
        same(observed.turn, plan.candidate.turn) &&
          observed.output === (plan.candidate.pass ? 'APPROVE ' : 'REJECT ') + candidate.sha,
      )
    }
    return candidate
  }

  async terminal(plan: Plan) {
    if (plan.status === 'cancelling') {
      const marker = join(this.#receipts, plan.seed.run + '.cancel')
      if (!existsSync(marker)) durable(marker, { run: plan.seed.run })
    }
    const keys = plan.pending.length ? plan.pending.map(taskKey) : ['review']
    const signal = AbortSignal.any([this.lifetime, AbortSignal.timeout(5000)])
    for (const key of keys) {
      const path = join(this.#receipts, plan.seed.run + '-' + key + '.intent')
      if (!existsSync(path)) continue
      const binding = intent.parse(JSON.parse(readFileSync(path, 'utf8')))
      ensure(binding.key === plan.seed.run + '-' + key)
      const title = 'forgecrade ' + binding.key + ' ' + binding.sha
      const rows = threadList
        .parse(
          JSON.parse(
            await this.port.cli(['thread', 'list', '--project', this.toy.repo, '--json'], signal),
          ),
        )
        .rows.filter((r) => r.title === title)
      const found = rows[0]
      if (rows.length !== 1 || !found || !found.latestRunId) return false
      const { thread } = detail.parse(
        JSON.parse(
          await this.port.cli(
            ['thread', 'show', found.threadId, '--messages', '8', '--json'],
            signal,
          ),
        ),
      )
      if (
        thread.title !== title ||
        thread.projectId !== found.projectId ||
        thread.threadId !== found.threadId ||
        thread.latestRunId !== found.latestRunId ||
        thread.runCount !== 1 ||
        thread.pendingRequestCount !== 0 ||
        thread.branch !== agentBranch(binding.key, binding.dispatchVersion) ||
        thread.providerInstanceId !== 'codex' ||
        !['completed', 'failed', 'interrupted', 'cancelled'].includes(thread.status)
      )
        return false
    }
    return true
  }

  async reviewCandidate(plan: Plan, signal: AbortSignal, check: () => void) {
    const { sha } = this.testedCandidate(plan)
    const result = await this.#turns.result(
      this.#intent(plan, 'review', sha),
      `Independently verify the synthetic invoice at commit ${sha}. Read net.txt, tax.txt, and total.txt in your checkout. The expected net is 100 cents for four units at 25 cents and the tax is 22 percent of the net. Check that the total equals net plus tax. Make no changes. Your entire final answer must be APPROVE ${sha} if these checks pass or REJECT ${sha} if a check fails.`,
      AbortSignal.any([signal, this.lifetime]),
      false,
      check,
    )
    ensure(result.output === 'APPROVE ' + sha || result.output === 'REJECT ' + sha)
    return CandidateReview.parse({
      sha,
      tests: 'invoice-arithmetic',
      pass: result.output === 'APPROVE ' + sha,
      turn: result.turn,
    })
  }
}
