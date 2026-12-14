import { execFile } from 'node:child_process'
import { readFileSync, realpathSync, lstatSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { DatabaseSync } from 'node:sqlite'
import { z } from 'zod'
import { LocalId, type WorkAttempt } from '@forgecrade/contracts'
import { sameWork } from '@forgecrade/domain'
import { ProjectJournal } from '@forgecrade/store'
import {
  type LocalProjects,
  directory,
  ensure,
  env,
  observeWorkerTurn,
  stopReason,
  withFixtureLockAsync,
  type T3PlanPort,
} from '@forgecrade/runtime'
import { binding, verifyReceipts } from './work-provider.js'
import { checkSource, WorkGit } from './work-git.js'
import { verifySuggestion } from './suggestion.js'

const exec = promisify(execFile)
const script = fileURLToPath(new URL('../../../scripts/t3-private.py', import.meta.url))

// This capability is independent of the live session. No broker, Codex, home,
// public network, writable checkout or control socket. T3 discovery writes
// disappear with the temporary overlay. An unsupported overlay fails closed.
export function offlineReader(root: string, a: WorkAttempt): T3PlanPort {
  const area = directory(join(root, a.id))
  const runtime = directory(join(area, 't3-runtime'))
  const worktrees = directory(join(runtime, 'worktrees', 'repo'))
  const repo = directory(join(root, 'repo'))
  const metadata = directory(join(repo, '.git'))
  const title = 'forgecrade ' + binding(a).key + ' ' + a.input
  let detail: unknown
  return {
    worktrees,
    interval(name) {
      const base = join(directory(join(area, 'intervals')), name)
      const marker = Number(readFileSync(base + '.started', 'utf8'))
      const value = z
        .strictObject({ startedAt: z.int().positive(), completedAt: z.int().positive() })
        .parse(JSON.parse(readFileSync(base + '.json', 'utf8')))
      ensure(marker === value.startedAt)
      return value
    },
    async cli(args, signal, authorize) {
      ensure(!authorize)
      if (sameWork(args, ['thread', 'list', '--project', repo, '--json'])) {
        const t3 = realpathSync(process.env.FORGECRADE_T3_BINARY ?? '')
        ensure(join(dirname(t3), 't3') === t3 && lstatSync(t3).isFile())
        const { stdout } = await exec(
          '/usr/bin/bwrap',
          [
            '--unshare-all',
            '--die-with-parent',
            '--new-session',
            '--clearenv',
            '--setenv',
            'HOME',
            '/tmp',
            '--setenv',
            'LANG',
            'C.UTF-8',
            '--setenv',
            'PATH',
            '/usr/bin:/bin',
            '--setenv',
            'GIT_CONFIG_NOSYSTEM',
            '1',
            '--setenv',
            'GIT_CONFIG_GLOBAL',
            '/dev/null',
            '--setenv',
            'GIT_TERMINAL_PROMPT',
            '0',
            '--setenv',
            'FORGECRADE_T3_HOME',
            runtime,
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
            '--tmpfs',
            '/tmp',
            '--ro-bind',
            dirname(t3),
            '/opt/t3',
            '--ro-bind',
            script,
            '/runtime/private.py',
            '--overlay-src',
            runtime,
            '--tmp-overlay',
            runtime,
            '--ro-bind',
            worktrees,
            worktrees,
            '--ro-bind',
            metadata,
            metadata,
            '--chdir',
            repo,
            '/usr/bin/python3',
            '/runtime/private.py',
            '--observe',
            title,
          ],
          { env, cwd: area, signal, timeout: 35000, killSignal: 'SIGKILL', maxBuffer: 524288 },
        )
        const [rows, item] = z.tuple([z.array(z.unknown()), z.unknown()]).parse(JSON.parse(stdout))
        detail = item
        return JSON.stringify(rows)
      }
      ensure(sameWork(args, ['thread', 'show', args[2], '--messages', '8', '--json']) && !!detail)
      return JSON.stringify(detail)
    },
  }
}

export async function observeWorker(
  state: string,
  projects: LocalProjects,
  ids: string[],
  reader = offlineReader,
) {
  const [project, id, attempt] = z.tuple([LocalId, LocalId, LocalId]).parse(ids)
  const signal = AbortSignal.timeout(45000)
  let reason = 'unavailable'
  try {
    return await withFixtureLockAsync(
      state,
      async () => {
        const file = join(state, 'state.sqlite')
        ensure(realpathSync(file) === file)
        const db = new DatabaseSync(file, { readOnly: true })
        try {
          const journal = new ProjectJournal(db, Date.now, file)
          const { entry, state: snapshot } = journal.read(projects.scope, project)
          const run = snapshot.runs.find((r) => r.id === id)
          const flow = run?.workflow
          const a = flow?.attempts.find((x) => x.id === attempt)
          if (
            !run ||
            !flow ||
            flow.mode !== 't3' ||
            flow.status !== 'paused' ||
            flow.gate ||
            flow.pendingDelivery ||
            !a ||
            a.outcome ||
            a.task === 'review' ||
            a.task === 'qa' ||
            flow.plan.binding?.source !== 'standard'
          )
            throw new Error('No suspended worker')
          reason = 'identity_changed'
          const source = (await projects.inspect(entry.name, signal, entry.identity)).repo
          const root = directory(join(state, 'workflows', id))
          const git = new WorkGit(root, source, run)
          const verify = async () => {
            await checkSource(source, run)
            await verifySuggestion(git, run)
            await verifyReceipts(git, run)
            projects.identify(entry.name, entry.identity)
            ensure(journal.read(projects.scope, project).state.version === snapshot.version)
            signal.throwIfAborted()
          }
          await verify()
          reason = 'turn_unconfirmed'
          const port = reader(root, a)
          ensure(port.worktrees === directory(join(root, a.id, 't3-runtime/worktrees/repo')))
          const observed = await observeWorkerTurn(root, port, binding(a), signal)
          if (!observed) return { status: 'paused', reason: 'turn_pending' }
          const { turn } = observed
          ensure(
            turn.startedAt >= a.startedAt &&
              turn.completedAt <= Date.now() &&
              turn.threadId !== run.planning?.turn?.threadId &&
              turn.runId !== run.planning?.turn?.runId &&
              !flow.attempts.some(
                (x) =>
                  x.outcome?.turn &&
                  (x.outcome.turn.threadId === turn.threadId ||
                    x.outcome.turn.runId === turn.runId),
              ),
          )
          reason = 'work_unconfirmed'
          const path = join(port.worktrees, turn.worktree)
          const commit = await git.observedCommit(path, a)
          if (!commit) return { status: 'paused', reason: 'no_attempt_commit' }
          reason = 'identity_changed'
          await verify()
          ensure((await git.observedCommit(path, a)) === commit)
          signal.throwIfAborted()
          return { status: 'paused', reason: 'evidence_verified', attempt, commit }
        } finally {
          db.close()
        }
      },
      signal,
    )
  } catch (error) {
    return { status: 'paused', reason: stopReason(error, signal) ?? reason }
  }
}
