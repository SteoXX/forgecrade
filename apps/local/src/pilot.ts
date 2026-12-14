import { execFileSync } from 'node:child_process'
import { mkdirSync, writeFileSync, closeSync, statSync, lstatSync } from 'node:fs'
import { join, dirname } from 'node:path'
import {
  IntakeCommand,
  workFiles,
  workSeed,
  workRef,
  pilotRequests,
  approvalLifetimeMs,
  workLimits,
} from '@forgecrade/contracts'
import {
  LocalProjects,
  acquireDirectory,
  directory,
  env,
  gitOptions,
  ensure,
  regular,
} from '@forgecrade/runtime'
import { Store, type ProjectJournal } from '@forgecrade/store'
import { pilotBase, pilotBranch } from './pilot-base.js'
import { Projects } from './projects.js'
import { observerSnapshot } from './worker-snapshot.js'

// Explicit fresh initialization. No input path, import, reset or overwrite option.
export function initializePilot(state: string) {
  mkdirSync(dirname(state), { recursive: true, mode: 0o700 })
  mkdirSync(state, { mode: 0o700 })
  const repo = join(state, 'projects', 'Pilot')
  mkdirSync(repo, { recursive: true, mode: 0o700 })
  const date = '2001-01-01T00:00:00Z'
  const git = (...args: string[]) =>
    execFileSync(
      '/usr/bin/git',
      [...gitOptions, '-c', 'user.name=Pilot', '-c', 'user.email=pilot@example.invalid', ...args],
      {
        cwd: repo,
        env: { ...env, GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date },
        timeout: 5000,
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'pipe'],
      },
    ).trimEnd()
  git('init', '--template=', '--object-format=sha1', '-q', '-b', pilotBranch)
  for (const [i, name] of workFiles.entries())
    writeFileSync(join(repo, name), workSeed[i] ?? '', { flag: 'wx', mode: 0o600 })
  git('add', '--', ...workFiles)
  git('commit', '-qm', 'Local pilot baseline')
  ensure(git('rev-parse', 'HEAD') === pilotBase && git('remote') === '')
  new Store(join(state, 'state.sqlite')).close()
  const local = new PilotLocal(join(state, 'projects'), dirname(state))
  writeFileSync(join(state, 'pilot.id'), identity(local), { flag: 'wx', mode: 0o600 })
  return { project: 'Pilot', branch: pilotBranch, base: pilotBase }
}

export class PilotLocal extends LocalProjects {
  private readonly initial = super.identify('Pilot').identity
  override identify(name: string, expected?: string) {
    ensure(name === 'Pilot' && (expected === undefined || expected === this.initial))
    return super.identify(name, this.initial)
  }
  override async branches(repo: string, signal: AbortSignal) {
    const heads = await this.git(repo, signal, [
      'for-each-ref',
      '--format=%(refname)',
      'refs/heads',
    ])
    ensure(heads.toString() === 'refs/heads/' + pilotBranch + '\n')
    const rows = await super.branches(repo, signal)
    ensure(rows.length === 1 && rows[0]?.branch === pilotBranch && rows[0].sha === pilotBase)
    ensure((await this.git(repo, signal, ['remote'])).length === 0)
    ensure(
      (await this.git(repo, signal, ['symbolic-ref', 'HEAD'])).toString().trimEnd() ===
        'refs/heads/' + pilotBranch,
    )
    return rows
  }
}

export class PilotProjects extends Projects {
  constructor(
    private readonly ledger: ProjectJournal,
    private readonly local: PilotLocal,
    signal: AbortSignal,
  ) {
    super(ledger, local, signal, false)
  }
  override async restore(input: unknown) {
    confirmPilotState(dirname(this.ledger.databasePath), this.local)
    return super.restore(input)
  }
  override async command(id: string, input: IntakeCommand) {
    const cmd = IntakeCommand.parse(input)
    if ('mode' in cmd) ensure(cmd.mode === 'local')
    if ('profile' in cmd) ensure(cmd.profile !== 'build')
    if ('sha' in cmd) ensure(cmd.sha === pilotBase)
    if (cmd.action === 'start') {
      ensure(cmd.branch === pilotBranch)
      // The journal also checks this command's version under its writer lock.
      const { state } = this.ledger.read(this.local.scope, id)
      ensure(
        this.ledger.replayed(cmd) ||
          (state.version === cmd.version && state.runs.length < pilotRequests),
      )
    }
    return super.command(id, cmd)
  }
}

function identity(local: PilotLocal) {
  return local.scope + ' ' + local.identify('Pilot').identity
}

function confirmPilotState(state: string, local: PilotLocal) {
  const info = statSync(directory(state))
  ensure((info.mode & 0o077) === 0 && info.uid === process.getuid?.())
  const db = lstatSync(join(state, 'state.sqlite'))
  ensure(db.isFile() && db.size > 0 && db.nlink === 1)
  regular(join(state, 'pilot.id'), identity(local))
}

export function pilotLocal(state: string, app: string) {
  const local = new PilotLocal(join(state, 'projects'), app)
  confirmPilotState(state, local)
  return local
}

// A bounded projection of the replayed journal. Names, text, diff, file paths,
// raw diagnostics and authorization IDs never enter the exported report.
export function pilotReport(state: string, local: PilotLocal) {
  const fd = acquireDirectory(state, undefined, true)
  try {
    const copy = observerSnapshot(state, fd)
    try {
      const ledger = copy.journal
      const projects = ledger.list(local.scope)
      ensure(projects.length <= 1)
      const runs = projects.flatMap(({ id, name }) => {
        ensure(name === 'Pilot')
        const { events, state: history } = ledger.read(local.scope, id)
        ensure(history.runs.length <= pilotRequests)
        return history.runs.map((run) => {
          const flow = run.workflow,
            attempts = flow?.attempts ?? []
          ensure(
            run.branch === pilotBranch &&
              run.sha === pilotBase &&
              run.profile !== 'build' &&
              (!flow || flow.mode === 'local') &&
              (!run.planning || run.planning.mode === 'local'),
          )
          let open = 0,
            peak = 0
          let decision: 'approve' | 'reject' | undefined
          const audit = []
          for (const { data, at, version } of events) {
            if (
              ('run' in data ? data.run : data.action === 'start' ? data.key : undefined) !== run.id
            )
              continue
            if (data.action === 'decide') decision = data.choice
            if (data.action === 'step') {
              if (data.step.kind === 'reserve') open++
              if (data.step.kind === 'finish') open--
              peak = Math.max(peak, open)
            }
            audit.push({
              version,
              at,
              event: data.action === 'step' ? data.step.kind : data.action,
            })
          }
          ensure(peak <= (flow?.plan.parallel ?? 0) && open >= 0)
          return {
            run: run.id,
            status: flow?.status ?? run.status,
            reason: flow?.reason ?? run.planning?.issue,
            pendingDelivery: flow?.pendingDelivery ?? false,
            decision,
            candidate: flow?.gate?.candidate,
            recordedRef: flow?.status === 'delivered' ? workRef(run.id) : undefined,
            seconds: run.seconds,
            plannerReservations: run.planning ? 1 : 0,
            standalone: run.result,
            parallel: flow?.plan.parallel,
            peakReservations: peak,
            unconfirmed: open,
            repairs: attempts.filter((a) => a.number > 1 && a.task !== 'qa').length,
            attempts: attempts.map((a) => ({
              role: a.task,
              number: a.number,
              input: a.input,
              commit: a.outcome?.commit,
              verdict: a.outcome?.verdict,
              durationMs: a.outcome?.durationMs,
            })),
            audit,
          }
        })
      })
      return {
        schema: 1,
        profile: 'pilot',
        base: pilotBase,
        remaining: pilotRequests - runs.length,
        limits: {
          requests: pilotRequests,
          activePlans: 1,
          standaloneChecks: 1,
          approvalLifetimeMs,
          ...workLimits,
          providerEnabled: false,
        },
        runs,
      }
    } finally {
      copy.close()
    }
  } finally {
    closeSync(fd)
  }
}
