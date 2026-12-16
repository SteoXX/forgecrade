import { approvalLifetimeMs, Binding, z } from './shared.js'

// A single bounded fixture. No free-form paths, prompts, commands or diff contents cross HTTP.
export const taskScope = {
  projectId: 'atlas-toy',
  runId: 'run-001',
  task: 'write-evidence',
  attempt: 1,
  branch: 'factory/m2/task',
} as const
const scope = z.strictObject({
  projectId: z.literal(taskScope.projectId),
  runId: z.literal(taskScope.runId),
  task: z.literal(taskScope.task),
  attempt: z.literal(taskScope.attempt),
  branch: z.literal(taskScope.branch),
})
const sha = z.string().regex(/^[0-9a-f]{40}$/)
const time = z.int().nonnegative().max(8_640_000_000_000_000)
export const evidenceText = 'forgecrade · synthetic M2 fixture\n'
export const FixtureDiff = z
  .string()
  .regex(
    /^diff --git a\/evidence\.txt b\/evidence\.txt\nnew file mode 100644\nindex 0{40}\.\.[0-9a-f]{40}\n--- \/dev\/null\n\+\+\+ b\/evidence\.txt\n@@ -0,0 \+1 @@\n\+forgecrade · synthetic M2 fixture\n$/,
  )
export const TaskBinding = Binding.extend({
  runtimeProject: z.string().regex(/^[A-Za-z0-9][A-Za-z0-9:_-]{0,127}$/),
  worktree: z.string().regex(/^factory-m2-task-[a-f0-9]{1,64}$/),
})
export type TaskBinding = z.infer<typeof TaskBinding>
export const Gate = scope.extend({
  id: z.uuid(),
  baseSha: sha,
  diffHash: z.string().regex(/^[a-f0-9]{64}$/),
  action: z.literal('record-result'),
  destination: z.literal('local-audit'),
  risk: z.literal('low'),
  actor: z.literal('local-reviewer'),
  expiresAt: time,
})
export type Gate = z.infer<typeof Gate>
const keyed = scope.extend({ key: z.string().regex(/^[a-z0-9-]{3,64}$/) })
export const TaskCommand = z.discriminatedUnion('op', [
  keyed.extend({ op: z.literal('register') }),
  keyed.extend({ op: z.literal('start'), baseSha: sha }),
  keyed.extend({ op: z.literal('decide'), gate: Gate, choice: z.enum(['approve', 'reject']) }),
])
export type TaskCommand = z.infer<typeof TaskCommand>
const event = z.strictObject({ sequence: z.int().positive(), at: time })
const taskReview = event.extend({
  status: z.literal('awaiting_approval'),
  gate: Gate,
  diff: FixtureDiff,
})
const taskFailure = event.extend({
  status: z.literal('failed'),
  reason: z.enum(['runtime', 'tests', 'isolation']),
})
export const TaskEvent = z.discriminatedUnion('status', [
  event.extend({
    status: z.literal('registered'),
    baseSha: sha,
    runtime: z.enum(['fixture', 't3']),
  }),
  event.extend({ status: z.literal('queued') }),
  event.extend({ status: z.literal('dispatched') }),
  event.extend({ status: z.literal('paused') }),
  event.extend({ status: z.literal('testing'), binding: TaskBinding }),
  taskFailure,
  taskReview,
  event.extend({ status: z.literal('invalidated') }),
  event.extend({
    status: z.literal('approved'),
    approvalId: z.uuid(),
    actor: z.literal('local-reviewer'),
  }),
  event.extend({
    status: z.literal('rejected'),
    approvalId: z.uuid(),
    actor: z.literal('local-reviewer'),
  }),
])
export type TaskEvent = z.infer<typeof TaskEvent>
type Status = TaskEvent['status']
const successors: Record<Status, readonly Status[]> = {
  registered: ['queued'],
  queued: ['dispatched'],
  dispatched: ['paused', 'testing', 'failed'],
  paused: ['testing', 'failed'],
  testing: ['failed', 'awaiting_approval'],
  awaiting_approval: ['invalidated', 'approved', 'rejected'],
  failed: [],
  approved: [],
  rejected: [],
  invalidated: [],
}
export function taskEnded(view: TaskView) {
  const last = view.events.at(-1)
  return last !== undefined && successors[last.status].length === 0
}
export const TaskView = scope
  .extend({ schema: z.literal(1), events: z.array(TaskEvent).max(8) })
  .refine(({ events }) => {
    const first = events[0]
    if (!first) return true
    if (first.status !== 'registered') return false
    return events.every((current, i) => {
      const prior = events[i - 1]
      if (
        current.sequence !== i + 1 ||
        (prior && (current.at < prior.at || !successors[prior.status].includes(current.status)))
      )
        return false
      if (current.status === 'awaiting_approval')
        return (
          current.gate.baseSha === first.baseSha &&
          current.gate.expiresAt === current.at + approvalLifetimeMs
        )
      if (current.status === 'approved' || current.status === 'rejected')
        return (
          prior?.status === 'awaiting_approval' &&
          prior.gate.id === current.approvalId &&
          current.at < prior.gate.expiresAt
        )
      return true
    })
  })
export type TaskView = z.infer<typeof TaskView>

export const BrowserTask = z.strictObject({
  events: z
    .array(
      z.union([
        taskFailure,
        event.extend({
          status: z
            .enum(TaskEvent.options.map((option) => option.shape.status.value))
            .exclude(['failed']),
        }),
      ]),
    )
    .max(8),
  review: taskReview.nullable(),
})
export type BrowserTask = z.infer<typeof BrowserTask>
