import { z } from './shared.js'

const sha = z.string().regex(/^[0-9a-f]{40}$/)
const time = z.int().nonnegative().max(8_640_000_000_000_000)
const moduleId = z.enum(['net', 'tax', 'total', 'summary'])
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
export const Review = job.extend({
  sha,
  scope: vote,
  arithmetic: vote,
  unchanged: z.literal(true).optional(),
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
  sources: z.array(job.extend({ sha })).length(4),
  commandHash: z.string().regex(/^[a-f0-9]{64}$/),
  expiresAt: time,
})
export type IntegrationGate = z.infer<typeof IntegrationGate>
export const IntegrationDecision = z.strictObject({
  gate: IntegrationGate,
  choice: z.enum(['approve', 'reject']),
})
export type IntegrationDecision = z.infer<typeof IntegrationDecision>
const event = z.strictObject({ at: time })
export const PlanEvent = z.discriminatedUnion('kind', [
  event.extend({
    kind: z.literal('planned'),
    run: z.uuid(),
    baseSha: sha,
    scenario: Scenario,
    graph: Graph,
  }),
  event.extend({ kind: z.literal('reserved'), jobs: z.array(job).min(1).max(2) }),
  event.extend({ kind: z.literal('reviewed'), reviews: z.array(Review).min(1).max(2) }),
  event.extend({ kind: z.literal('requested'), gate: IntegrationGate }),
  event.extend({ kind: z.literal('decided'), decision: IntegrationDecision }),
  event.extend({ kind: z.literal('conflict') }),
  event.extend({ kind: z.literal('invalidated') }),
  event.extend({ kind: z.literal('integrated'), sha }),
])
export type PlanEvent = z.infer<typeof PlanEvent>
