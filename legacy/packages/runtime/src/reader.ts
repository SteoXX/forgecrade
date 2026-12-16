import { z } from 'zod'
import { Binding, type Run } from '@forgecrade/contracts'
import type { Observation } from '@forgecrade/domain'

export interface Reader {
  probe(): unknown
  list(run: Run): unknown
  show(threadId: string, run: Run): unknown
  worktreeHead(path: string, run: Run): unknown
}

export function supports(...options: string[]) {
  return z.string().refine((help) => {
    const declarations = new Set<string>()
    let flags = false
    for (const line of help.split(/\r?\n/)) {
      if (/^\S/.test(line)) flags = line === 'FLAGS'
      const name = flags && /^ {2}(--[a-z][a-z0-9-]*)(?=\s|$)/.exec(line)?.[1]
      if (name) declarations.add(name)
    }
    return options.every((option) => declarations.has(option))
  })
}
const profile = z.object({
  version: z.literal('t3 v0.1.16'),
  listHelp: supports('--json', '--project'),
  showHelp: supports('--json'),
})
const row = z.object({
  title: z.string(),
  projectId: z.string(),
  threadId: Binding.shape.threadId,
  latestRunId: Binding.shape.runtimeRunId,
})
const detail = z.object({
  thread: row.extend({
    runCount: z.literal(1),
    pendingRequestCount: z.int().nonnegative(),
    status: z.enum(['running', 'completed', 'failed', 'cancelled']),
    providerInstanceId: z.literal('codex'),
    branch: z.string(),
    worktreePath: z.string(),
  }),
  error: z.unknown(),
})

export type ExpectedThread = { projectId: string; title: string; branch: string; worktree: string }
export function identity(run: Run): ExpectedThread {
  const suffix = run.projectId + '-' + run.runId
  return {
    projectId: run.projectId,
    title: suffix + ' ' + run.task + ' ' + run.baseSha,
    branch: 'fixture/' + suffix,
    worktree: '/fixture/worktrees/' + suffix,
  }
}

// Read-only adapter for the pinned public list/show shape. No process launcher.
export class ThreadReader {
  constructor(private readonly reader: Reader) {
    profile.parse(reader.probe())
  }
  inspect(run: Run, expected = identity(run)): Observation {
    const uncertain = { kind: 'uncertain' } as const
    try {
      const listing = z.array(row).parse(this.reader.list(run))
      // Filtering first could hide conflicting metadata for the very same thread.
      if (new Set(listing.map((item) => item.threadId)).size !== listing.length) return uncertain
      const matches = listing.filter(
        (item) => item.projectId === expected.projectId && item.title === expected.title,
      )
      const [match, duplicate] = matches
      if (!match || duplicate) return uncertain
      const { thread, error } = detail.parse(this.reader.show(match.threadId, run))
      if (
        thread.projectId !== expected.projectId ||
        thread.threadId !== match.threadId ||
        thread.latestRunId !== match.latestRunId ||
        thread.title !== expected.title ||
        thread.branch !== expected.branch ||
        thread.worktreePath !== expected.worktree ||
        this.reader.worktreeHead(expected.worktree, run) !== run.baseSha ||
        thread.pendingRequestCount !== 0 ||
        (thread.status !== 'failed' && error !== null)
      )
        return uncertain
      const binding = Binding.parse({ threadId: thread.threadId, runtimeRunId: thread.latestRunId })
      return { kind: 'observed', status: thread.status, binding }
    } catch {
      // Loss of transport, malformed responses and a partial write have no retry authority.
      return uncertain
    }
  }
}
