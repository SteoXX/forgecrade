import {
  IntakeCommand,
  ProjectView,
  Registration,
  type IntakeRun,
  type CheckResult,
} from '@forgecrade/contracts'
import { Conflict } from '@forgecrade/domain'
import type { LocalProjects } from '@forgecrade/runtime'
import type { ProjectJournal } from '@forgecrade/store'

const interrupted = { exit: -1, durationMs: 0, outcome: 'interrupted' } as const
export class Projects {
  private readonly active = new Set<Promise<void>>()
  constructor(
    private readonly journal: ProjectJournal,
    private readonly git: LocalProjects,
    private readonly signal: AbortSignal,
  ) {}
  list() {
    return { root: this.git.scope, projects: this.journal.list(this.git.scope) }
  }
  register(input: Registration) {
    const cmd = Registration.parse(input)
    if (cmd.root !== this.git.scope) throw new Conflict('Root changed')
    const { repo, identity } = this.git.inspect(cmd.name)
    if (!this.git.branches(repo).length) throw new Conflict('No local branches')
    return { id: this.journal.register(this.git.scope, identity, cmd), name: cmd.name }
  }
  private open(id: string) {
    const { entry, state } = this.journal.read(this.git.scope, id)
    const { repo } = this.git.inspect(entry.name, entry.identity)
    return { repo, state }
  }
  read(id: string) {
    const { repo, state } = this.open(id)
    return ProjectView.parse({ ...state, branches: this.git.branches(repo) })
  }
  command(id: string, input: IntakeCommand) {
    const cmd = IntakeCommand.parse(input)
    if (cmd.project !== id) throw new Conflict('Wrong project')
    const scope = this.git.scope
    const next = this.journal.command(scope, cmd, () => {
      this.signal.throwIfAborted()
      const { repo, state } = this.open(id)
      if (
        cmd.action === 'start' &&
        !this.git.branches(repo).some((b) => b.branch === cmd.branch && b.sha === cmd.sha)
      )
        throw new Conflict('Branch changed')
      if (cmd.action === 'authorize') {
        const run = state.runs.find((r) => r.id === cmd.run)
        if (
          !run ||
          run.profile !== cmd.profile ||
          run.sha !== cmd.sha ||
          run.status !== 'ready' ||
          state.version !== cmd.version
        )
          throw new Conflict('Check unavailable')
        this.git.inputs(repo, run)
      }
    })
    if (next && cmd.action === 'authorize') {
      const run = next.runs.find((r) => r.id === cmd.run)
      if (!run || run.authorization !== cmd.key) throw new Conflict('Missing authorization')
      const work = this.perform(id, run, cmd.key)
        .catch(() => {
          /* A durable reservation is never redispatched. */
        })
        .finally(() => this.active.delete(work))
      this.active.add(work)
    }
    return this.read(id)
  }
  private async perform(id: string, run: IntakeRun, key: string) {
    let outcome: CheckResult = interrupted
    try {
      const { repo, state } = this.open(id)
      if (
        state.runs.some(
          (r) => r.id === run.id && r.authorization === key && r.status === 'checking',
        )
      ) {
        const result = await this.git.check(repo, run, this.signal)
        this.signal.throwIfAborted()
        this.open(id)
        outcome = result
      }
    } catch {
      /* No stdout, command or filesystem details in the journal. */
    }
    this.journal.finish(this.git.scope, id, run.id, key, outcome)
  }
  // Called only after this service has acquired the single loopback listener.
  recover() {
    for (const { id } of this.list().projects) {
      for (const run of this.journal.read(this.git.scope, id).state.runs) {
        if (run.status === 'checking' && run.authorization)
          this.journal.finish(this.git.scope, id, run.id, run.authorization, interrupted)
      }
    }
  }
  async wait() {
    await Promise.all(this.active)
  }
}
