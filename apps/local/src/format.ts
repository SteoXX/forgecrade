import { randomUUID } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { z } from 'zod'
import {
  approvalLifetimeMs,
  FormatCommand,
  FormatEvidence,
  FormatGate,
  FormatProject,
  FormatStart,
  type FormatView,
  formatRef,
  formatBrief,
  PlanTurn,
} from '@forgecrade/contracts'
import {
  T3Turns,
  directory,
  durable,
  ensure,
  withFixtureLock,
  type T3PlanPort,
} from '@forgecrade/runtime'
import {
  candidate,
  confirm,
  original,
  publish,
  register,
  runTests,
  verifyCandidate,
  verifyTree,
} from './format-git.js'
import { t3Session } from './t3-session.js'

type Role = 'minutes' | 'inspect'
const registry = FormatProject.extend({ repo: z.string(), inode: z.string() })
const review = z.strictObject({ turn: PlanTurn, pass: z.boolean() })
const decision = FormatGate.extend({
  action: z.enum(['approve', 'reject']),
  at: z.int().positive(),
})
type Project = z.infer<typeof registry>
const brief = formatBrief.request + ' ' + formatBrief.criterion

export class FormatService {
  readonly repo: string
  private active: Promise<void> | undefined
  private readonly sessions = new Map<Role, T3PlanPort>()
  constructor(
    readonly root: string,
    private readonly signal: AbortSignal,
    private readonly connect = t3Session,
    private readonly testCommit = runTests,
  ) {
    mkdirSync(root, { recursive: true, mode: 0o700 })
    this.repo = join(directory(root), 'repo')
  }
  private file(name: string) {
    return join(this.root, name + '.json')
  }
  private read<T>(name: string, schema: z.ZodType<T>) {
    const path = this.file(name)
    if (!existsSync(path)) return undefined
    return schema.parse(JSON.parse(readFileSync(path, 'utf8')))
  }
  private put(name: string, value: unknown) {
    const path = this.file(name)
    if (existsSync(path)) ensure(readFileSync(path, 'utf8') === JSON.stringify(value))
    else durable(path, value)
  }
  private project() {
    const project = this.read('registry', registry)
    if (project) {
      ensure(
        project.repo === this.repo && project.inode === String(statSync(directory(this.repo)).ino),
      )
      original(this.repo, project.base)
    }
    return project
  }
  private port(role: Role) {
    let session = this.sessions.get(role)
    if (!session) {
      session = this.connect(join(this.root, role), this.root, this.signal, role)
      this.sessions.set(role, session)
    }
    return session
  }
  private turns(role: Role) {
    return new T3Turns(this.root, this.port(role), this.signal, (path, branch, sha) =>
      verifyTree(this.repo, path, branch, sha, role === 'minutes'),
    )
  }
  private binding(p: Project, role: Role, sha: string) {
    return {
      version: 1,
      key: p.run + '-' + role,
      sha,
      model: 'gpt-6-luna',
      dispatchVersion: 2,
    } as const
  }
  private async execute(p: Project) {
    const request = this.read('start', FormatStart)
    ensure(request?.run === p.run && request.base === p.base)
    const authorize = () => {
      this.signal.throwIfAborted()
      ensure(this.project()?.run === p.run)
      return { token: 1, expiresAt: Date.now() + 8000 }
    }
    const existing = this.read('evidence', FormatEvidence)
    // Once a result exists, even loss of the dispatch record cannot authorize a new turn.
    if (existing) ensure(existsSync(join(this.root, 't3-receipts', p.run + '-minutes.intent')))
    if (this.read('review', review) || this.read('gate', FormatGate))
      ensure(existsSync(join(this.root, 't3-receipts', p.run + '-inspect.intent')))
    const implementation = await this.turns('minutes').result(
      this.binding(p, 'minutes', p.base),
      brief +
        ' Use node:test and node:assert/strict. Only the two existing files are writable. Use shell redirection directly into each file, without temporary files or renames. No Git. Tests run separately. Reply only DONE.',
      this.signal,
      false,
      authorize,
    )
    ensure(implementation.output === 'DONE')
    const path = join(this.port('minutes').worktrees, implementation.turn.worktree)
    if (existing) verifyCandidate(path, p.base, existing.candidate, existing.diff)
    const result = existing ?? candidate(this.root, path, p.base)
    const test = this.testCommit(this.repo, result.candidate)
    const evidence = FormatEvidence.parse({
      ...result,
      implementation: implementation.turn,
      exit: test.exit,
      output: test.output,
    })
    this.put('evidence', evidence)
    if (!test.accepted) {
      this.put('failed', true)
      return
    }
    const sha = result.candidate
    const reviewer = await this.turns('inspect').result(
      this.binding(p, 'inspect', sha),
      brief +
        ' Independently review format.mjs and format.test.mjs at ' +
        sha +
        '. Read both files. Check implementation and meaningful regression assertions. No Git, no edits. Reply only APPROVE ' +
        sha +
        ' or REJECT ' +
        sha +
        '.',
      this.signal,
      false,
      authorize,
    )
    ensure(
      reviewer.turn.threadId !== implementation.turn.threadId &&
        ['APPROVE ' + sha, 'REJECT ' + sha].includes(reviewer.output),
    )
    const pass = reviewer.output === 'APPROVE ' + sha
    this.put('review', { turn: reviewer.turn, pass })
    if (!pass) {
      this.put('failed', true)
      return
    }
    this.verify(p, evidence)
    this.put('gate', {
      run: p.run,
      base: p.base,
      candidate: sha,
      expiresAt: reviewer.turn.completedAt + approvalLifetimeMs,
      destination: formatRef,
    })
  }
  private verify(p: Project, e: z.infer<typeof FormatEvidence>) {
    const start = this.read('start', FormatStart)
    ensure(
      this.project()?.run === p.run &&
        e.exit === 0 &&
        start?.run === p.run &&
        start.base === p.base,
    )
    const impl = this.turns('minutes').stored(this.binding(p, 'minutes', p.base))
    const reviewer = this.turns('inspect').stored(this.binding(p, 'inspect', e.candidate))
    const observed = this.read('review', review)
    ensure(
      impl.output === 'DONE' &&
        reviewer.output === 'APPROVE ' + e.candidate &&
        observed?.pass === true &&
        JSON.stringify(impl.turn) === JSON.stringify(e.implementation) &&
        JSON.stringify(reviewer.turn) === JSON.stringify(observed.turn),
    )
    verifyCandidate(
      join(this.port('minutes').worktrees, impl.turn.worktree),
      p.base,
      e.candidate,
      e.diff,
    )
    verifyCandidate(
      join(this.port('inspect').worktrees, reviewer.turn.worktree),
      p.base,
      e.candidate,
      e.diff,
    )
  }
  view(): FormatView {
    try {
      const p = this.project()
      if (!p) return { status: 'empty' }
      const view: FormatView = { status: 'registered', project: { run: p.run, base: p.base } }
      if (!this.read('start', FormatStart)) return view
      const evidence = this.read('evidence', FormatEvidence)
      if (evidence) view.evidence = evidence
      const reviewer = this.read('review', review)
      if (reviewer) view.reviewer = reviewer.turn
      const gate = this.read('gate', FormatGate)
      const choice = this.read('decision', decision)
      if (this.active) view.status = 'running'
      else if (this.read('failed', z.literal(true))) view.status = 'failed'
      else if (choice?.action === 'reject') view.status = 'rejected'
      else if (choice) {
        ensure(
          gate?.candidate === choice.candidate &&
            choice.run === p.run &&
            choice.base === p.base &&
            choice.at < choice.expiresAt,
        )
        confirm(this.repo, p.run, choice.candidate)
        view.status = 'delivered'
      } else if (
        !gate ||
        !evidence ||
        !reviewer ||
        !['minutes', 'inspect'].every((role) =>
          existsSync(join(this.root, 't3-receipts', p.run + '-' + role + '.receipt')),
        )
      )
        view.status = 'paused'
      else if (Date.now() >= gate.expiresAt) view.status = 'expired'
      else {
        view.status = 'review'
        view.gate = gate
      }
      return view
    } catch {
      return { status: 'paused' }
    }
  }
  command(input: FormatCommand) {
    const cmd = FormatCommand.parse(input)
    withFixtureLock(
      this.root,
      () => {
        const p = this.project()
        if (cmd.action === 'register') {
          if (!p) {
            const base = register(this.root)
            this.put('registry', {
              run: randomUUID(),
              base,
              repo: this.repo,
              inode: String(statSync(this.repo).ino),
            })
          }
          return
        }
        if (!p || p.run !== cmd.run || p.base !== cmd.base) throw new Error('Unbound run')
        const previous = this.read('decision', decision)
        if (cmd.action === 'start' || cmd.action === 'reconcile') {
          if (cmd.action === 'start') {
            if (this.read('start', FormatStart)) return
            this.put('start', cmd)
          } else ensure(this.view().status === 'paused' && !previous)
          if (!this.active)
            this.active = Promise.resolve()
              .then(() => this.execute(p))
              .catch(() => undefined)
              .finally(() => {
                this.active = undefined
              })
          return
        }
        const gate = this.read('gate', FormatGate)
        const evidence = this.read('evidence', FormatEvidence)
        if (
          !gate ||
          !evidence ||
          gate.candidate !== cmd.candidate ||
          gate.expiresAt !== cmd.expiresAt ||
          gate.run !== p.run ||
          gate.base !== p.base ||
          evidence.candidate !== cmd.candidate
        )
          throw new Error('Stale gate')
        if (previous) {
          ensure(previous.action === cmd.action && previous.candidate === cmd.candidate)
          return
        }
        ensure(this.view().status === 'review')
        if (cmd.action === 'approve') {
          this.verify(p, evidence)
          const reviewer = this.read('review', review)
          ensure(!!reviewer && gate.expiresAt === reviewer.turn.completedAt + approvalLifetimeMs)
          const test = this.testCommit(this.repo, evidence.candidate)
          ensure(test.accepted && test.exit === evidence.exit && test.output === evidence.output)
          this.verify(p, evidence)
        }
        const at = Date.now()
        ensure(at < gate.expiresAt)
        this.put('decision', { ...cmd, at })
        if (cmd.action === 'approve') {
          ensure(Date.now() < gate.expiresAt)
          publish(this.repo, p.run, p.base, gate.candidate, gate.expiresAt)
        }
      },
      this.signal,
    )
    return this.view()
  }
  wait() {
    return this.active
  }
}
