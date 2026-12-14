import { Binding, approvalLifetimeMs, z } from './shared.js'
export { Binding, approvalLifetimeMs } from './shared.js'
export * from './slice.js'
// Two synthetic scopes for isolation tests. The HTTP gateway serves a single scope.
export const fixtureProject = 'atlas-demo'
export const fixtureRun = 'run-048'
export const ProjectId = z.enum([fixtureProject, 'lumen-demo'])
export type ProjectId = z.infer<typeof ProjectId>
const runId = z.string().regex(/^run-[0-9]{3,8}$/)
const sha = z.string().regex(/^[0-9a-f]{40}$/)
const key = z.string().regex(/^[a-z0-9][a-z0-9-]{2,63}$/)
const time = z.int().nonnegative().max(8_640_000_000_000_000)
const context = { projectId: ProjectId, runId, baseSha: sha }
const task = z.enum(['export-orders', 'theme-tokens', 'verify-cache'])
export const Start = z.strictObject({ ...context, key, task })
export type Start = z.infer<typeof Start>
export const Decision = z.strictObject({
  ...context,
  key,
  approvalId: z.uuid(),
  actor: z.literal('local-reviewer'),
  action: z.literal('record-result'),
  choice: z.enum(['approve', 'reject']),
})
export type Decision = z.infer<typeof Decision>
export const Status = z.enum([
  'queued',
  'running',
  'paused',
  'awaiting_approval',
  'completed',
  'cancelled',
  'failed',
])
export type Status = z.infer<typeof Status>
export function canReconcile(status: Status) {
  return status === 'running' || status === 'paused'
}
export const Run = z
  .strictObject({
    ...context,
    task,
    status: Status,
    version: z.int().positive(),
    binding: Binding.nullable(),
    approval: z
      .strictObject({ id: z.uuid(), expiresAt: time, action: z.literal('record-result') })
      .nullable(),
  })
  .refine((r) => (r.status === 'awaiting_approval') === (r.approval !== null))
  .refine(
    (r) =>
      !['awaiting_approval', 'completed', 'failed', 'cancelled'].includes(r.status) ||
      r.binding !== null,
  )
export type Run = z.infer<typeof Run>
export const EventKind = z.enum([
  'requested',
  'dispatched',
  'uncertain',
  'observed',
  'approved',
  'rejected',
])
export type EventKind = z.infer<typeof EventKind>
const outcomes: Record<EventKind, readonly Status[]> = {
  requested: ['queued'],
  dispatched: ['running'],
  uncertain: ['paused'],
  observed: ['running', 'awaiting_approval', 'failed', 'cancelled'],
  approved: ['completed'],
  rejected: ['cancelled'],
}
export const Audit = z
  .strictObject({
    sequence: z.int().positive(),
    ...context,
    version: z.int().positive(),
    status: Status,
    kind: EventKind,
    at: time,
    actor: z.enum(['fixture', 'local-reviewer']),
    approvalId: z.uuid().nullable(),
  })
  .refine((event) => {
    const decision = event.kind === 'approved' || event.kind === 'rejected'
    const needsId = decision || event.status === 'awaiting_approval'
    return (
      outcomes[event.kind].includes(event.status) &&
      event.actor === (decision ? 'local-reviewer' : 'fixture') &&
      (event.approvalId !== null) === needsId
    )
  })
export type Audit = z.infer<typeof Audit>

function follows(previous: Audit | undefined, event: Audit) {
  if (!previous) return event.kind === 'requested' && event.version === 1
  if (event.version !== previous.version + 1) return false
  switch (event.kind) {
    case 'requested':
      return false
    case 'dispatched':
      return previous.status === 'queued'
    case 'uncertain':
      return previous.status === 'running'
    case 'observed':
      // An unchanged running observation is a no-op once the binding exists.
      return (
        canReconcile(previous.status) &&
        !(previous.kind === 'observed' && event.status === 'running')
      )
    case 'approved':
    case 'rejected':
      return (
        previous.status === 'awaiting_approval' &&
        event.approvalId === previous.approvalId &&
        event.at >= previous.at &&
        event.at < previous.at + approvalLifetimeMs
      )
  }
}

export const Projection = z
  .strictObject({
    source: z.literal('synthetic-fixture'),
    projectId: ProjectId,
    runs: z.array(Run),
    events: z.array(Audit),
  })
  .refine((p) => {
    const runs = new Map(p.runs.map((r) => [r.runId, r]))
    if (runs.size !== p.runs.length || p.runs.some((r) => r.projectId !== p.projectId)) return false
    // Sequence numbers are global, so a project may have gaps. Run versions may not.
    const latest = new Map<string, Audit>()
    const observed = new Set<string>()
    const requests = new Set<string>()
    let sequence = 0
    for (const event of [...p.events].reverse()) {
      const run = runs.get(event.runId)
      if (
        !run ||
        event.projectId !== p.projectId ||
        event.baseSha !== run.baseSha ||
        event.sequence <= sequence ||
        !follows(latest.get(event.runId), event)
      )
        return false
      if (event.kind === 'observed') observed.add(event.runId)
      if (event.status === 'awaiting_approval') {
        if (!event.approvalId || requests.has(event.approvalId)) return false
        requests.add(event.approvalId)
      }
      latest.set(event.runId, event)
      sequence = event.sequence
    }
    return p.runs.every((run) => {
      const last = latest.get(run.runId)
      if (
        !last ||
        last.status !== run.status ||
        last.version !== run.version ||
        observed.has(run.runId) !== (run.binding !== null)
      )
        return false
      return (
        !run.approval ||
        (run.approval.id === last.approvalId &&
          run.approval.expiresAt === last.at + approvalLifetimeMs)
      )
    })
  })
export type Projection = z.infer<typeof Projection>
export * from './plan.js'

import { PlanStatus } from './plan.js'
import { TaskEvent } from './slice.js'
const receiptHash = z.string().regex(/^[0-9a-f]{64}$/)
export const OperationReceipts = z.array(
  z.strictObject({ project: ProjectId, key, run: runId, hash: receiptHash }),
)
export const TaskReceipts = z.array(
  z.union([
    z.strictObject({ key: z.null(), hash: z.null() }),
    z.strictObject({ key: z.string().regex(/^[a-z0-9-]{3,64}$/), hash: receiptHash }),
  ]),
)
export const BackupSummary = z.strictObject({
  version: z.int().positive(),
  fingerprint: receiptHash,
  runs: z.array(z.strictObject({ project: ProjectId, run: runId, status: Status })),
  task: z.enum(TaskEvent.options.map((option) => option.shape.status.value)).nullable(),
  plan: z
    .strictObject({
      run: z.uuid(),
      status: PlanStatus,
      paused: z.boolean(),
      turns: z.int().min(0).max(8),
    })
    .nullable(),
})

import { BrowserPlan } from './plan.js'
import { BrowserTask } from './slice.js'
import { FormatView } from './format.js'
export const pilotRequests = 8
export const Dashboard = z.strictObject({
  schema: z.literal(1),
  planner: z.literal('t3').optional(),
  minutes: FormatView.optional(),
  projectsEnabled: z.literal(true).optional(),
  pilot: z.literal(true).optional(),
  task: BrowserTask,
  plan: BrowserPlan.nullable(),
})
export type Dashboard = z.infer<typeof Dashboard>
export * from './format.js'
export * from './intake.js'
export * from './workflow.js'
export * from './suggestion.js'
export * from './preview.js'
export * from './execution.js'
export * from './delivery.js'
