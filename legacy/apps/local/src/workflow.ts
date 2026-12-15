import { busy, PlannerReceipts } from './planner-receipts.js'
import { suggest, verifySuggestion, peerSuggestion, type PeerSuggestion } from './suggestion.js'
import { randomUUID } from 'node:crypto'
import { mkdirSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import {
  approvalLifetimeMs,
  workLimits,
  type IntakeCommand,
  type IntakeRun,
  type WorkStep,
} from '@forgecrade/contracts'
import {
  readyTasks,
  validateWork,
  sameWork,
  proposeWork,
  selectionIssue,
  verifyConfirmation,
} from '@forgecrade/domain'
import {
  directory,
  ensure,
  ProviderStop,
  stopReason,
  type LocalProjects,
} from '@forgecrade/runtime'
import type { ProjectJournal } from '@forgecrade/store'
import { WorkGit, checkSource, inspectSource, type CatalogBench } from './work-git.js'
import { performWork, verifyReceipts, InconclusiveQA, workerGit } from './work-provider.js'

type Step = WorkStep['step']
export class Workflows {
  readonly receipts: PlannerReceipts
  private readonly root: string
  private active: { run: string; controller: AbortController; work: Promise<void> } | undefined
  constructor(
    private journal: ProjectJournal,
    private local: LocalProjects,
    private lifetime: AbortSignal,
    readonly live: boolean,
    private peer: PeerSuggestion = peerSuggestion,
    private readonly perform: typeof performWork = performWork,
    private readonly catalog?: CatalogBench,
  ) {
    this.receipts = new PlannerReceipts(journal, local.scope, lifetime)
    this.root = join(dirname(journal.databasePath), 'workflows')
    mkdirSync(this.root, { recursive: true, mode: 0o700 })
    directory(this.root)
  }
  private context(project: string, id: string) {
    const { entry, state } = this.journal.read(this.local.scope, project)
    const run = state.runs.find((r) => r.id === id)
    if (!run) throw new Error('Missing intake')
    const identify = () => this.local.identify(entry.name, entry.identity)
    const git = new WorkGit(join(this.root, id), identify().repo, run, this.catalog)
    return { git, run, identify }
  }
  private step(project: string, run: string, step: Step) {
    return this.journal.step(this.local.scope, project, run, () => step)
  }
  private async verify(git: WorkGit, run: IntakeRun) {
    if (!run.workflow) throw new Error('Unknown work')
    await checkSource(git.source, run, git.catalog)
    await git.validate(run.workflow)
    await verifySuggestion(git, run)
    await verifyReceipts(git, run)
  }
  private invalidate(project: string, run: IntakeRun, reason: 'conflict' | 'expired') {
    // A concurrent decision can have consumed this exact gate during Git validation.
    const current = this.journal
      .read(this.local.scope, project)
      .state.runs.find((r) => r.id === run.id)?.workflow
    if (current?.status === 'gate' && sameWork(current.gate, run.workflow?.gate))
      this.step(project, run.id, { kind: 'hold', reason })
  }
  // A committed decision is consumed. Only inspect the exact private ref,
  // reflog, receipts and objects, never repeat publication.
  async reconcileDelivery(project: string, run: IntakeRun) {
    const flow = run.workflow,
      gate = flow?.gate
    if (!flow?.pendingDelivery || !gate) return
    try {
      const { git, identify } = this.context(project, run.id)
      await this.verify(git, run)
      await git.confirm(gate.candidate, gate.id)
      identify()
      this.step(project, run.id, { kind: 'delivered', candidate: gate.candidate })
    } catch {
      // Any doubt keeps the original approval and its evidence on hold.
    }
  }
  async observe(project: string, run: IntakeRun) {
    const gate = run.workflow?.gate
    if (run.workflow?.status !== 'gate' || !gate) return
    if (gate.expiresAt > Date.now()) {
      try {
        const { git, identify } = this.context(project, run.id)
        await this.verify(git, run)
        const diff = await git.candidateDiff(gate.candidate)
        identify()
        if (Date.now() < gate.expiresAt) return diff
      } catch {
        this.invalidate(project, run, 'conflict')
        return
      }
    }
    if (gate.expiresAt <= Date.now()) this.invalidate(project, run, 'expired')
    return undefined
  }
  async compose(cmd: Extract<IntakeCommand, { action: 'compose' }>) {
    const { git, run, identify } = this.context(cmd.project, cmd.run)
    ensure(
      run.profile === 'test' &&
        cmd.sha === run.sha &&
        !run.planning &&
        !run.proposal &&
        (run.status === 'ready' || (run.status === 'needs_input' && !!run.selection)),
    )
    const source = selectionIssue(cmd.selection)
      ? undefined
      : await inspectSource(git.source, run, cmd.selection.files, git.catalog).catch(
          () => undefined,
        )
    identify()
    return proposeWork(cmd.project, run, cmd.selection, source?.kind)
  }
  async preflight(cmd: IntakeCommand) {
    if (cmd.action !== 'launch' && cmd.action !== 'decide') return
    const { git, run, identify } = this.context(cmd.project, cmd.run)
    if (cmd.action === 'launch') {
      ensure(
        !this.active &&
          run.status === 'ready' &&
          cmd.sha === run.sha &&
          !!cmd.plan.binding &&
          (cmd.mode === 'local' || (this.live && cmd.plan.binding.source === 'standard')),
      )
      verifyConfirmation(run, cmd)
      ensure(sameWork(validateWork(run, cmd.plan, cmd.project), run.proposal))
      await verifySuggestion(git, run)
      await checkSource(git.source, run, git.catalog)
    } else if (cmd.choice === 'approve') {
      ensure(
        !this.active && run.workflow?.status === 'gate' && sameWork(cmd.gate, run.workflow.gate),
      )
      try {
        await this.verify(git, run)
      } catch (error) {
        this.invalidate(cmd.project, run, 'conflict')
        throw error
      }
    }
    identify()
  }
  guard(cmd: IntakeCommand) {
    if (cmd.action === 'cancelPlanner') ensure(!this.receipts.saving(cmd.attempt))
    if (cmd.action === 'suggest') ensure(!this.active && (cmd.mode === 'local' || this.live))
    if (cmd.action === 'launch' || (cmd.action === 'decide' && cmd.choice === 'approve'))
      ensure(!this.active)
    this.lifetime.throwIfAborted()
  }
  start(cmd: IntakeCommand) {
    if ((cmd.action === 'pause' || cmd.action === 'cancelPlanner') && this.active?.run === cmd.run)
      this.active.controller.abort()
    if (
      cmd.action !== 'suggest' &&
      cmd.action !== 'launch' &&
      !(cmd.action === 'decide' && cmd.choice === 'approve')
    )
      return
    const project = cmd.project,
      run = cmd.run
    const controller = new AbortController()
    const signal = AbortSignal.any([
      controller.signal,
      this.lifetime,
      AbortSignal.timeout(cmd.action === 'suggest' ? workLimits.plannerMs : workLimits.planMs),
    ])
    const work = Promise.resolve()
      .then(async () => {
        if (cmd.action === 'suggest') await this.plan(project, run, signal)
        else if (cmd.action === 'launch') await this.execute(project, run, signal)
        else {
          const { git, run: request, identify } = this.context(project, run)
          if (request.workflow?.status !== 'approved') throw new Error('Missing gate')
          await verifySuggestion(git, request)
          await verifyReceipts(git, request)
          await git.publish(request.workflow, () => {
            signal.throwIfAborted()
            identify()
          })
          this.step(project, run, { kind: 'delivered', candidate: cmd.gate.candidate })
        }
      })
      .catch(async (error: unknown) => {
        const reason = stopReason(error, signal)
        controller.abort()
        if (cmd.action === 'suggest') {
          try {
            const request = this.journal
              .read(this.local.scope, project)
              .state.runs.find((r) => r.id === run)
            if (request?.status === 'planning')
              this.receipts.reconcile(project, request, { issue: reason ?? 'unconfirmed' })
          } catch {
            // Preserve any existing evidence. Observation can retry without dispatch.
          }
          return
        }
        await this.hold(
          project,
          run,
          reason ?? (error instanceof InconclusiveQA ? error.stage : undefined),
        )
      })
      .finally(() => {
        if (this.active?.run === run) this.active = undefined
      })
    this.active = { run, controller, work }
  }
  private async hold(
    project: string,
    run: string,
    reason: ReturnType<typeof stopReason> | InconclusiveQA['stage'],
  ) {
    for (let n = 0; ; n++) {
      try {
        const request = this.journal
          .read(this.local.scope, project)
          .state.runs.find((r) => r.id === run)
        const current = request?.workflow
        if (current && ['running', 'approved'].includes(current.status))
          this.step(project, run, { kind: 'hold', reason: reason ?? 'ambiguous' })
        return
      } catch (err) {
        if (this.lifetime.aborted || (!busy(err) && n >= 2)) return
        await delay(Math.min(500, 25 * (n + 1)))
      }
    }
  }
  observePlanning(project: string, run: IntakeRun) {
    if (run.planning && this.journal.now() >= run.planning.expiresAt && this.active?.run === run.id)
      this.active.controller.abort()
    this.receipts.reconcile(project, run)
  }
  private async plan(project: string, id: string, signal: AbortSignal) {
    const { git, run } = this.context(project, id)
    const p = run.planning
    if (!p) throw new Error('Missing reservation')
    const guard = () => {
      signal.throwIfAborted()
      const current = this.context(project, id).run
      ensure(
        current.status === 'planning' &&
          sameWork(current.planning, p) &&
          this.journal.now() < p.expiresAt,
      )
    }
    guard()
    const result = await suggest(project, git, p, signal, guard, this.peer)
    guard()
    this.receipts.reconcile(project, run, result)
  }
  async preview(project: string, run: IntakeRun) {
    try {
      const { git, identify } = this.context(project, run.id)
      await checkSource(git.source, run, git.catalog)
      await verifySuggestion(git, run)
      identify()
      return true
    } catch {
      return false
    }
  }
  private async execute(project: string, id: string, signal: AbortSignal) {
    const { git } = this.context(project, id)
    const current = () => {
      signal.throwIfAborted()
      const { run } = this.context(project, id)
      if (run.workflow?.status !== 'running') throw new Error('Work stopped')
      return { run, flow: run.workflow }
    }
    current()
    await git.init()
    for (;;) {
      const { run, flow } = current()
      await this.verify(git, run)
      current()
      if (flow.attempts.at(-1)?.outcome?.verdict === 'approved') {
        this.journal.step(this.local.scope, project, id, (at) => ({
          kind: 'gate',
          gate: {
            id: randomUUID(),
            candidate: flow.attempts.at(-1)?.input ?? '',
            expiresAt: at + approvalLifetimeMs,
          },
        }))
        return
      }
      const tasks = readyTasks(run).slice(0, flow.plan.parallel)
      ensure(tasks.length > 0)
      const batch = []
      for (const task of tasks) {
        const input = await git.combine(task.parents)
        current()
        const attempt = { ...task, id: randomUUID(), input }
        this.step(project, id, { kind: 'reserve', attempt })
        batch.push(attempt)
      }
      const fence = new AbortController()
      const wave = AbortSignal.any([signal, fence.signal])
      let cause: ProviderStop | undefined
      let holding: Promise<void> | undefined
      const onStop = (error: ProviderStop) => {
        // Keep the first provider reason ahead of secondary aborts and
        // inconclusive peers. Quota takes precedence only among observed reports.
        if (cause && (cause.reason === 'quota' || error.reason !== 'quota')) return
        cause = error
        fence.abort(error)
        if (error.reason === 'quota') holding = this.hold(project, id, error.reason)
      }
      // Drain workers only for cleanup. Authorization closes synchronously,
      // including while a sibling is waiting for its dispatch handshake.
      const results = await Promise.allSettled(
        batch.map(async (a) => {
          const guard = () => {
            wave.throwIfAborted()
            const { flow } = current()
            ensure(flow.attempts.some((r) => r.id === a.id && !r.outcome && r.input === a.input))
          }
          try {
            guard()
            const outcome = await this.perform({
              git: workerGit(git, a),
              run,
              a,
              signal: wave,
              guard,
              onStop,
            })
            guard()
            this.step(project, id, { kind: 'finish', outcome })
          } catch (error) {
            if (error instanceof ProviderStop) onStop(error)
            throw error
          }
        }),
      )
      if (holding) await holding
      if (cause) throw cause
      const failed = results.find((r) => r.status === 'rejected')
      if (failed?.status === 'rejected') throw failed.reason
    }
  }
  recover(project: string, run: IntakeRun) {
    if (this.active?.run === run.id) return
    this.receipts.reconcile(project, run, { issue: 'unconfirmed' })
    const flow = run.workflow
    if (!flow) return
    // No automatic re-dispatch after process loss, including an uncertain publication.
    if (flow.status === 'running' || flow.status === 'approved')
      this.step(project, run.id, { kind: 'hold', reason: 'ambiguous' })
    else if (flow.status === 'gate' && flow.gate && flow.gate.expiresAt <= Date.now())
      this.step(project, run.id, { kind: 'hold', reason: 'expired' })
  }
  async wait() {
    await this.active?.work
    await this.receipts.wait()
  }
}
