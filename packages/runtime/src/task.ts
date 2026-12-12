import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { basename, join } from 'node:path'
import { z } from 'zod'
import { TaskBinding, evidenceText, taskScope } from '@forgecrade/contracts'
import { supports } from './reader.js'
import { ToyRepository } from './toy.js'

export type Snapshot =
  { status: 'completed'; binding: TaskBinding } | { status: 'failed' | 'unknown' }
export interface TaskRuntime {
  readonly kind: 'fixture' | 't3'
  submit(sha: string): void
  inspect(sha: string): Snapshot
}

const receipt = z.strictObject({ sha: z.string(), binding: TaskBinding })
export class ToyPeer implements TaskRuntime {
  readonly kind = 'fixture'
  constructor(private readonly git: ToyRepository) {}
  submit(sha: string) {
    const binding = TaskBinding.parse({
      worktree: 'factory-m2-task-' + randomUUID().replaceAll('-', ''),
      runtimeProject: taskScope.projectId,
      threadId: 'mcp:' + randomUUID(),
      runtimeRunId: randomUUID(),
    })
    const path = this.git.createFixtureTree(sha, binding.worktree)
    writeFileSync(join(path, 'evidence.txt'), evidenceText, { flag: 'wx', flush: true })
    writeFileSync(join(this.git.root, 'receipt.json'), JSON.stringify({ sha, binding }), {
      flag: 'wx',
      flush: true,
      mode: 0o600,
    })
  }
  inspect(sha: string): Snapshot {
    const saved = receipt.parse(
      JSON.parse(readFileSync(join(this.git.root, 'receipt.json'), 'utf8')),
    )
    if (saved.sha !== sha || saved.binding.runtimeProject !== taskScope.projectId)
      return { status: 'unknown' }
    return { status: 'completed', binding: saved.binding }
  }
}

const listing = z
  .array(
    z.object({
      title: z.string(),
      projectId: TaskBinding.shape.runtimeProject,
      threadId: TaskBinding.shape.threadId,
      latestRunId: TaskBinding.shape.runtimeRunId,
    }),
  )
  .length(1)
const detail = z.object({
  thread: listing.element.extend({
    branch: z.literal(taskScope.branch),
    providerInstanceId: z.literal('codex'),
    worktreePath: z.string(),
    runCount: z.literal(1),
    pendingRequestCount: z.literal(0),
    status: z.enum(['completed', 'failed', 'cancelled', 'running']),
  }),
  error: z.unknown(),
})
type Cli = (...args: string[]) => string

// The caller supplies the public CLI transport. No host runtime is discovered or started.
export class T3Task implements TaskRuntime {
  readonly kind = 't3'
  constructor(
    private readonly cli: Cli,
    private readonly git?: Pick<ToyRepository, 'verify'>,
  ) {
    z.literal('t3 v0.1.16').parse(cli('--version').trim())
    for (const [command, ...flags] of [
      ['start', '--worktree', '--branch', '--title', '--provider', '--model'],
      ['list', '--project'],
      ['show'],
    ] as const) {
      supports('--base-dir', '--json', ...flags).parse(cli('thread', command, '--help'))
    }
  }
  submit(sha: string) {
    this.cli(
      'thread',
      'start',
      '/fixture/repo',
      'Write the synthetic M2 evidence file.',
      '--provider',
      'codex',
      '--model',
      'gpt-5.2',
      '--worktree',
      sha,
      '--branch',
      taskScope.branch,
      '--title',
      'forgecrade M2 ' + sha,
      '--json',
    )
  }
  inspect(sha: string): Snapshot {
    const [item] = listing.parse(
      JSON.parse(this.cli('thread', 'list', '--project', '/fixture/repo', '--json')),
    )
    if (!item || item.title !== 'forgecrade M2 ' + sha) return { status: 'unknown' }
    const { thread, error } = detail.parse(
      JSON.parse(this.cli('thread', 'show', item.threadId, '--json')),
    )
    const worktree = basename(thread.worktreePath)
    if (
      thread.projectId !== item.projectId ||
      thread.threadId !== item.threadId ||
      thread.latestRunId !== item.latestRunId ||
      thread.title !== item.title ||
      thread.worktreePath !== '/fixture/state/worktrees/repo/' + worktree
    )
      return { status: 'unknown' }
    const binding = TaskBinding.safeParse({
      runtimeProject: item.projectId,
      threadId: item.threadId,
      runtimeRunId: item.latestRunId,
      worktree,
    })
    if (!binding.success || (thread.status !== 'failed' && error !== null))
      return { status: 'unknown' }
    if (thread.status === 'failed' || thread.status === 'cancelled') {
      if (!this.git) return { status: 'unknown' }
      try {
        // A failed turn can leave a clean worktree, but must still prove its identity and HEAD.
        this.git.verify(sha, binding.data.worktree, 'optional')
        return { status: 'failed' }
      } catch {
        return { status: 'unknown' }
      }
    }
    if (thread.status !== 'completed') return { status: 'unknown' }
    return { status: 'completed', binding: binding.data }
  }
}

// Only the disposable namespace harness calls this transport. It exposes the synthetic peer only.
export function isolatedT3(signal: AbortSignal) {
  if (
    process.cwd() !== '/fixture' ||
    process.env.HOME !== '/fixture' ||
    realpathSync('/fixture/bin/codex') !== '/m0/fixture-codex.mjs'
  )
    throw new Error('Expected isolated peer')
  return new T3Task(
    (...args) => {
      signal.throwIfAborted()
      return execFileSync(
        '/runtime/t3',
        args[0] === '--version' ? args : [...args, '--base-dir', '/fixture/state'],
        {
          cwd: '/fixture',
          encoding: 'utf8',
          timeout: 15000,
          maxBuffer: 512000,
          stdio: ['ignore', 'pipe', 'pipe'],
        },
      )
    },
    new ToyRepository('/fixture', signal),
  )
}
