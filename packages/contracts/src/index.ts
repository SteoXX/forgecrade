import { z } from 'zod'

// Keep browser validation compatible with the local gateway's script policy.
z.config({ jitless: true })

// Two synthetic scopes for isolation tests. The HTTP gateway serves a single scope.
export const ProjectId = z.enum(['atlas-demo', 'lumen-demo'])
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
export const Binding = z.strictObject({
  threadId: z.string().regex(/^mcp:[0-9a-f-]{36}$/),
  runtimeRunId: z.string().min(1).max(128),
})
export type Binding = z.infer<typeof Binding>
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
export const Audit = z.strictObject({
  sequence: z.int().positive(),
  ...context,
  version: z.int().positive(),
  status: Status,
  kind: EventKind,
  at: time,
  actor: z.enum(['fixture', 'local-reviewer']),
  approvalId: z.uuid().nullable(),
})
export type Audit = z.infer<typeof Audit>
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
    const remaining = new Map(p.runs.map((r) => [r.runId, r.version]))
    let previous = Infinity
    for (const event of p.events) {
      const run = runs.get(event.runId)
      if (
        !run ||
        event.projectId !== p.projectId ||
        event.baseSha !== run.baseSha ||
        event.sequence >= previous ||
        event.version !== remaining.get(event.runId) ||
        (event.version === run.version && event.status !== run.status)
      )
        return false
      previous = event.sequence
      remaining.set(event.runId, event.version - 1)
    }
    return [...remaining.values()].every((count) => count === 0)
  })
export type Projection = z.infer<typeof Projection>
