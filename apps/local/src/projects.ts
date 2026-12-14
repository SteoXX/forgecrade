import { execFile } from 'node:child_process'
import { promisify, isDeepStrictEqual } from 'node:util'
import { fileURLToPath } from 'node:url'
import { dirname } from 'node:path'
import { busy } from './planner-receipts.js'
import type { PeerSuggestion } from './suggestion.js'
import { Workflows } from './workflow.js'
import { lstatSync, readFileSync, unlinkSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
import {
  RestoreReport,
  SnapshotRequest,
  standaloneChecks,
  IntakeCommand,
  ProjectView,
  Registration,
  ProjectResult,
  LocalBranch,
  CheckResult,
  type IntakeRun,
} from '@forgecrade/contracts'
import { Conflict } from '@forgecrade/domain'
import { durable, env, retireCheck, type LocalProjects } from '@forgecrade/runtime'
import type { ProjectJournal } from '@forgecrade/store'

const interrupted = { exit: -1, durationMs: 0, outcome: 'interrupted' } as const
const receipt = ProjectResult.extend({ root: Registration.shape.root, sha: LocalBranch.shape.sha })
type Inputs = Awaited<ReturnType<LocalProjects['inputs']>>
export class Projects {
  private restoring = false
  private readonly active = new Set<Promise<void>>()
  private readonly failed = new Set<string>()
  private readonly workflows: Workflows
  constructor(
    private readonly journal: ProjectJournal,
    private readonly git: LocalProjects,
    private readonly signal: AbortSignal,
    live = false,
    peer?: PeerSuggestion,
    workflows?: Workflows,
  ) {
    this.workflows = workflows ?? new Workflows(journal, git, signal, live, peer)
  }
  private deadline() {
    return AbortSignal.any([this.signal, AbortSignal.timeout(4000)])
  }
  list() {
    return { root: this.git.scope, projects: this.journal.list(this.git.scope) }
  }
  async restore(input: unknown) {
    const { digest } = SnapshotRequest.parse(input)
    if (this.restoring) throw new Conflict('Restore in progress')
    this.restoring = true
    try {
      const { stdout } = await promisify(execFile)(
        process.execPath,
        [fileURLToPath(new URL('./archive-reader.js', import.meta.url)), digest, this.git.scope],
        {
          cwd: dirname(this.journal.databasePath),
          env,
          timeout: 30000,
          maxBuffer: 16384,
          killSignal: 'SIGKILL',
          signal: this.signal,
        },
      )
      const report = RestoreReport.parse(JSON.parse(stdout))
      if (report.digest !== digest) throw new Conflict('Snapshot changed')
      return report
    } finally {
      this.restoring = false
    }
  }
  async register(input: Registration) {
    const cmd = Registration.parse(input)
    if (cmd.root !== this.git.scope) throw new Conflict('Root changed')
    const signal = this.deadline()
    const { repo, identity } = await this.git.inspect(cmd.name, signal)
    if (!(await this.git.branches(repo, signal)).length) throw new Conflict('No local branches')
    signal.throwIfAborted()
    this.git.identify(cmd.name, identity)
    return { id: this.journal.register(this.git.scope, identity, cmd), name: cmd.name }
  }
  private async open(id: string, signal: AbortSignal) {
    if (this.failed.has(id)) throw new Conflict('Persistence unavailable')
    const { entry } = this.journal.read(this.git.scope, id)
    const { repo } = await this.git.inspect(entry.name, signal, entry.identity)
    const branches = await this.git.branches(repo, signal)
    const validate = () => {
      signal.throwIfAborted()
      this.git.identify(entry.name, entry.identity)
    }
    validate()
    let state = this.journal.read(this.git.scope, id).state
    const planning = state.runs.filter((run) => run.status === 'planning')
    for (const run of planning) this.workflows.observePlanning(id, run)
    if (planning.length) state = this.journal.read(this.git.scope, id).state
    return { repo, branches, validate, state }
  }
  async read(id: string) {
    const opened = await this.open(id, this.deadline())
    const { branches } = opened
    let state = opened.state
    const uncertain = state.runs.filter((r) => r.workflow?.pendingDelivery)
    for (const run of uncertain) await this.workflows.reconcileDelivery(id, run)
    if (uncertain.length) state = this.journal.read(this.git.scope, id).state
    const gated = state.runs.find((run) => run.workflow?.status === 'gate')
    const diff = gated ? await this.workflows.observe(id, gated) : undefined
    const preview = state.runs.filter((run) => run.status === 'ready' && run.planning?.digest)
    const verified = new Set<string>()
    for (const run of preview) if (await this.workflows.preview(id, run)) verified.add(run.id)
    const current = gated || preview.length ? this.journal.read(this.git.scope, id).state : state
    for (const run of current.runs) {
      if (
        run.status === 'planning' &&
        run.planning &&
        this.workflows.receipts.saving(run.planning.id)
      )
        run.plannerPersisting = true
      if (run.status === 'ready' && run.planning?.digest && !verified.has(run.id))
        run.previewBlocked = true
    }
    const reviewed = current.runs.find((run) => run.id === gated?.id)?.workflow
    if (diff && reviewed?.status === 'gate' && reviewed.gate?.id === gated?.workflow?.gate?.id)
      reviewed.diff = diff
    return ProjectView.parse({
      ...(this.workflows.live && { liveWork: true }),
      ...current,
      branches,
    })
  }
  async command(id: string, input: IntakeCommand) {
    const cmd = IntakeCommand.parse(input)
    if (cmd.project !== id) throw new Conflict('Wrong project')
    const scope = this.git.scope
    const signal = this.deadline()
    const { repo, state, branches, validate } = await this.open(id, signal)
    if (this.journal.replayed(cmd)) return this.read(id)
    if (state.version !== cmd.version && cmd.action !== 'pause') throw new Conflict('Stale request')
    if (
      cmd.action === 'start' &&
      (!branches.some((b) => b.branch === cmd.branch && b.sha === cmd.sha) ||
        (await this.git.head(repo, cmd.branch, signal)) !== cmd.sha)
    )
      throw new Conflict('Branch changed')
    let inputs: Inputs | undefined
    if (cmd.action === 'authorize') {
      const run = state.runs.find((r) => r.id === cmd.run)
      if (!run || run.profile !== cmd.profile || run.sha !== cmd.sha || run.status !== 'ready')
        throw new Conflict('Check unavailable')
      inputs = await this.git.inputs(repo, run, signal)
    }
    const resolution = cmd.action === 'compose' ? await this.workflows.compose(cmd) : undefined
    await this.workflows.preflight(cmd)
    // Only the identity check and the journal's version comparison run under the lock.
    const next = this.journal.command(
      scope,
      cmd,
      () => {
        validate()
        if (cmd.action === 'authorize' && this.active.size >= standaloneChecks)
          throw new Conflict('Local runner capacity')
        this.workflows.guard(cmd)
      },
      resolution,
    )
    if (next) this.workflows.start(cmd)
    if (next && cmd.action === 'authorize' && inputs) {
      const run = next.runs.find((r) => r.id === cmd.run)
      if (!run || run.authorization !== cmd.key) throw new Conflict('Missing authorization')
      const work = this.perform(id, run, cmd.key, inputs)
        .catch(() => {
          this.failed.add(id)
        })
        .finally(() => this.active.delete(work))
      this.active.add(work)
    }
    if (next?.runs.some((r) => r.status === 'ready' && r.planning?.digest)) return this.read(id)
    return ProjectView.parse({
      ...(this.workflows.live && { liveWork: true }),
      ...(next ?? this.journal.read(scope, id).state),
      branches,
    })
  }
  private binding(project: string, run: IntakeRun, authorization: string) {
    return {
      action: 'result' as const,
      project,
      run: run.id,
      authorization,
      root: this.git.scope,
      sha: run.sha,
    }
  }
  private file(key: string) {
    return this.journal.databasePath + '.check-' + key + '.json'
  }
  private async perform(id: string, run: IntakeRun, key: string, inputs: Inputs) {
    let result: CheckResult
    try {
      result = CheckResult.parse(
        await this.git.check(inputs, run, this.signal, {
          root: dirname(this.journal.databasePath),
          id: key,
        }),
      )
    } catch {
      result = this.signal.aborted ? interrupted : { ...interrupted, outcome: 'unavailable' }
    }
    const value = receipt.parse({ ...this.binding(id, run, key), result })
    const path = this.file(key)
    // Publish before attempting SQLite. Only persistence, never the command, can retry.
    durable(path, value)
    for (let wait = 25; ; wait = Math.min(wait * 2, 500)) {
      try {
        this.journal.finish(this.git.scope, id, run.id, key, result)
        break
      } catch (error) {
        if (!busy(error)) throw error
        if (this.signal.aborted) return
        await delay(wait)
      }
    }
    unlinkSync(path)
  }
  // The CLI retains exclusive service ownership through shutdown and write completion.
  recover() {
    for (const { id } of this.list().projects) {
      for (const run of this.journal.read(this.git.scope, id).state.runs) {
        this.workflows.recover(id, run)
        for (const a of run.workflow?.attempts ?? [])
          if (a.task === 'qa' || a.task === 'review')
            retireCheck({ root: dirname(this.journal.databasePath), id: a.id })
        const key = run.authorization
        if (!key) continue
        retireCheck({ root: dirname(this.journal.databasePath), id: key })
        const path = this.file(key)
        const info = lstatSync(path, { throwIfNoEntry: false })
        if (!info) {
          if (run.status === 'checking')
            this.journal.finish(this.git.scope, id, run.id, key, interrupted)
          continue
        }
        if (!info.isFile() || info.size > 4096) throw new Conflict('Invalid receipt')
        const { result, ...binding } = receipt.parse(JSON.parse(readFileSync(path, 'utf8')))
        if (!isDeepStrictEqual(binding, this.binding(id, run, key)))
          throw new Conflict('Receipt mismatch')
        this.journal.finish(this.git.scope, id, run.id, key, result)
        unlinkSync(path)
      }
    }
  }
  async wait() {
    await Promise.all(this.active)
    await this.workflows.wait()
  }
}
