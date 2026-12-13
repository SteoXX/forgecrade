import { z } from './shared.js'

const sha = z.string().regex(/^[0-9a-f]{40}$/)
const time = z.int().nonnegative().max(8_640_000_000_000_000)
export const moduleId = z.enum(['net', 'tax', 'total', 'summary'])
export type ModuleId = z.infer<typeof moduleId>
export const Graph = z.strictObject({
  limit: z.int().min(1).max(2),
  nodes: z
    .array(z.strictObject({ id: moduleId, needs: z.array(moduleId).max(2) }))
    .min(1)
    .max(4),
})
export type Graph = z.infer<typeof Graph>
export const Scenario = z.enum(['standard', 'conflict', 'exhausted'])
export type PlanScenario = z.infer<typeof Scenario>
const job = z.strictObject({
  task: moduleId,
  attempt: z.union([z.literal(1), z.literal(2)]),
  parents: z.array(sha).min(1).max(2),
})
export type Job = z.infer<typeof job>
const vote = z.strictObject({ sha, pass: z.boolean() })
const threadId = z.string().regex(/^[a-zA-Z0-9:%-]{1,100}$/)
export const PlanTurn = z.strictObject({
  projectId: threadId,
  threadId,
  runId: threadId,
  worktree: z.string().regex(/^[a-z0-9-]{1,160}$/),
  inputSha: sha,
  startedAt: time,
  completedAt: time,
})
export type PlanTurn = z.infer<typeof PlanTurn>
export const CandidateReview = z.strictObject({
  sha,
  tests: z.literal('invoice-arithmetic'),
  pass: z.boolean(),
  turn: PlanTurn,
})
export type CandidateReview = z.infer<typeof CandidateReview>
export const Review = job.extend({
  sha,
  scope: vote,
  arithmetic: vote,
  unchanged: z.literal(true).optional(),
  turn: PlanTurn.optional(),
})
export type Review = z.infer<typeof Review>
export const destination = 'refs/forgecrade/private/invoice'
export const IntegrationGate = z.strictObject({
  schema: z.literal(1),
  id: z.uuid(),
  project: z.literal('invoice-toy'),
  run: z.uuid(),
  action: z.literal('integrate'),
  destination: z.literal(destination),
  risk: z.literal('local'),
  actor: z.literal('local-reviewer'),
  baseSha: sha,
  sources: z.array(job.extend({ sha })).min(3).max(4),
  candidateSha: sha.optional(),
  commandHash: z.string().regex(/^[a-f0-9]{64}$/),
  expiresAt: time,
})
export type IntegrationGate = z.infer<typeof IntegrationGate>
export const IntegrationDecision = z.strictObject({
  gate: IntegrationGate,
  choice: z.enum(['approve', 'reject']),
})
export type IntegrationDecision = z.infer<typeof IntegrationDecision>
export const PlanLimits = z.strictObject({
  concurrency: z.int().min(1).max(2),
  turns: z.int().min(1).max(8),
  durationMs: z.int().min(1).max(900_000),
})
export type PlanLimits = z.infer<typeof PlanLimits>
export const PlanControl = z.strictObject({
  run: z.uuid(),
  key: z.uuid(),
  actor: z.literal('local-reviewer'),
  action: z.enum(['pause', 'resume', 'cancel']),
})
export type PlanControl = z.infer<typeof PlanControl>
export const DashboardStart = z.strictObject({
  project: z.literal('invoice-toy'),
  run: z.uuid(),
  key: z.uuid(),
  action: z.enum(['start', 'reconcile', 'cancel']),
})
export type DashboardStart = z.infer<typeof DashboardStart>
const publicationSnapshot = z.string().regex(/^(?:v2:)?[a-f0-9]{64}$/)
const token = z.int().positive()
const lease = z.strictObject({ token, pid: z.int().positive().max(4194304) })
const event = z.strictObject({ at: time })
export const PlanEvent = z.discriminatedUnion('kind', [
  event.extend({
    kind: z.literal('planned'),
    run: z.uuid(),
    baseSha: sha,
    scenario: Scenario,
    graph: Graph,
    limits: PlanLimits.optional(),
    runtime: z.literal('t3').optional(),
    dispatchVersion: z.literal(2).optional(),
    reviewerLease: z.literal(true).optional(),
  }),
  event.extend({
    kind: z.literal('reserved'),
    jobs: z.array(job).min(1).max(2),
    lease: lease.optional(),
  }),
  event.extend({ kind: z.literal('dashboard-requested'), command: DashboardStart }),
  event.extend({ kind: z.literal('candidate-reserved'), lease }),
  event.extend({ kind: z.literal('unconfirmed'), token }),
  event.extend({ kind: z.literal('heartbeat'), token }),
  event.extend({ kind: z.literal('reclaimed'), lease }),
  event.extend({ kind: z.literal('controlled'), command: PlanControl }),
  event.extend({
    kind: z.literal('stopped'),
    token,
    reason: z.enum(['uncertain', 'expired', 'interrupted', 'cancel']),
  }),
  event.extend({ kind: z.literal('limited'), reason: z.enum(['turns', 'duration']) }),
  event.extend({ kind: z.literal('reviewed'), reviews: z.array(Review).min(1).max(2) }),
  event.extend({ kind: z.literal('candidate-reviewed'), review: CandidateReview }),
  event.extend({ kind: z.literal('candidate-paused') }),
  event.extend({ kind: z.literal('requested'), gate: IntegrationGate }),
  event.extend({
    kind: z.literal('decided'),
    decision: IntegrationDecision,
    snapshot: publicationSnapshot.optional(),
  }),
  event.extend({ kind: z.literal('conflict') }),
  event.extend({ kind: z.literal('invalidated') }),
  event.extend({ kind: z.literal('integrated'), sha }),
])
export type PlanEvent = z.infer<typeof PlanEvent>

export const PlanStatus = z.enum([
  'running',
  'cancelling',
  'cancelled',
  'budget_exhausted',
  'reserved',
  'exhausted',
  'awaiting_approval',
  'approved',
  'rejected',
  'invalidated',
  'conflict',
  'integrated',
])
const activeLease = lease.extend({ expiresAt: time })
const state = z.strictObject({
  paused: z.boolean(),
  turns: z.int().min(0).max(8),
  lease: activeLease.optional(),
  hold: z.enum(['unconfirmed', 'uncertain', 'interrupted', 'expired']).optional(),
  limit: z.enum(['duration', 'turns']).optional(),
  seed: PlanEvent.options[0],
  reviews: z.array(Review).max(8),
  candidate: CandidateReview.optional(),
  pending: z.array(job).max(2),
  status: PlanStatus,
  gate: IntegrationGate.optional(),
  decision: IntegrationDecision.optional(),
  snapshot: publicationSnapshot.optional(),
  integratedSha: sha.optional(),
})
export type PlanState = z.infer<typeof state>
export const PlanSnapshot = z.discriminatedUnion('status', [
  state.extend({ status: z.literal('cancelling') }),
  state.extend({ status: z.literal('reserved') }),
  state.extend({
    status: PlanStatus.exclude(['reserved', 'cancelling']),
    lease: z.never().optional(),
  }),
])
export type PlanSnapshot = z.infer<typeof PlanSnapshot>
export const PlanOutput = PlanSnapshot.transform((plan) => {
  const { lease, ...rest } = plan
  return lease ? { ...rest, lease: { token: lease.token, expiresAt: lease.expiresAt } } : rest
})
export const PlanAudit = z.array(PlanEvent).transform((events) =>
  events.map((event, index) => {
    const sequence = index + 1
    if ('lease' in event && event.lease)
      return { ...event, sequence, lease: { token: event.lease.token } }
    return { ...event, sequence }
  }),
)

// Browser projection. Never serialize leases, control keys or raw event payloads.
const numeric = z.string().regex(/^[0-9]{1,3}$/)
export const InvoiceChange = z.strictObject({
  file: moduleId,
  before: numeric.nullable(),
  after: numeric,
})
export type InvoiceChange = z.infer<typeof InvoiceChange>
export const BrowserPlan = state
  .omit({ snapshot: true, lease: true, decision: true, reviews: true })
  .extend({
    reviews: z.array(Review.extend({ change: InvoiceChange.nullable() })).max(8),
    log: z
      .array(
        z.strictObject({
          sequence: token,
          at: time,
          kind: z.enum(PlanEvent.options.map((option) => option.shape.kind.value)),
          detail: z
            .enum([
              'pause',
              'resume',
              'cancel',
              'approve',
              'reject',
              'uncertain',
              'interrupted',
              'expired',
              'turns',
              'duration',
            ])
            .optional(),
        }),
      )
      .min(1)
      .max(40),
  })
export type BrowserPlan = z.infer<typeof BrowserPlan>
