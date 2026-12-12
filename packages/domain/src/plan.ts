import { createHash } from 'node:crypto'
import {
  approvalLifetimeMs,
  destination,
  Graph,
  IntegrationGate,
  type Job,
  type ModuleId,
  type PlanEvent,
  type Review,
  type IntegrationDecision,
} from '@forgecrade/contracts'
import { Conflict } from './conflict.js'

function requirePlan(condition: unknown): asserts condition {
  if (!condition) throw new Conflict('Inconsistent plan')
}
export function same(a: unknown, b: unknown) {
  return JSON.stringify(a) === JSON.stringify(b)
}

// Kahn's algorithm, preserving declaration order among ready nodes.
export function validateGraph(raw: unknown) {
  const graph = Graph.parse(raw)
  const pending = new Map(graph.nodes.map((node) => [node.id, node]))
  requirePlan(pending.size === graph.nodes.length)
  const ordered: Graph['nodes'] = []
  while (pending.size) {
    const ready = [...pending.values()].filter((node) =>
      node.needs.every((id) => ordered.some((prev) => prev.id === id)),
    )
    requirePlan(ready.length)
    for (const node of ready) {
      requirePlan(new Set(node.needs).size === node.needs.length)
      ordered.push(node)
      pending.delete(node.id)
    }
  }
  return { ...graph, nodes: ordered }
}
export const invoiceGraph = validateGraph({
  limit: 2,
  nodes: [
    { id: 'net', needs: [] },
    { id: 'tax', needs: [] },
    { id: 'total', needs: ['net', 'tax'] },
    { id: 'summary', needs: ['net'] },
  ],
})

export function council(review: Review) {
  requirePlan(review.scope.sha === review.sha && review.arithmetic.sha === review.sha)
  if (review.unchanged) requirePlan(review.attempt === 2 && !review.arithmetic.pass)
  return review.scope.pass && review.arithmetic.pass
}

type Seed = Extract<PlanEvent, { kind: 'planned' }>
export interface Plan {
  seed: Seed
  reviews: Review[]
  pending: Job[]
  status:
    | 'running'
    | 'reserved'
    | 'exhausted'
    | 'awaiting_approval'
    | 'approved'
    | 'rejected'
    | 'invalidated'
    | 'conflict'
    | 'integrated'
  gate?: IntegrationGate
  decision?: IntegrationDecision
  integratedSha?: string
}

function latest(plan: Plan, task: ModuleId) {
  return plan.reviews
    .slice()
    .reverse()
    .find((review) => review.task === task)
}

export function nextWave(plan: Plan) {
  const jobs: Job[] = []
  for (const node of plan.seed.graph.nodes) {
    const prior = latest(plan, node.id)
    if (prior && council(prior)) continue
    const parents: string[] = []
    for (const id of node.needs) {
      const input = latest(plan, id)
      if (input && council(input)) parents.push(input.sha)
    }
    if (parents.length !== node.needs.length) continue
    if (prior) {
      requirePlan(prior.attempt === 1)
      jobs.push({ task: node.id, attempt: 2, parents: [prior.sha] })
    } else
      jobs.push({
        task: node.id,
        attempt: 1,
        parents: parents.length ? parents : [plan.seed.baseSha],
      })
    if (jobs.length === plan.seed.graph.limit) break
  }
  return jobs
}

export function requestIntegration(plan: Plan, id: string, at: number): IntegrationGate {
  const { run, baseSha, graph } = plan.seed
  const sources = graph.nodes.map(({ id }) => {
    const review = latest(plan, id)
    requirePlan(review && council(review))
    const { task, attempt, parents, sha } = review
    return { task, attempt, parents, sha }
  })
  const command = { run, baseSha, destination, sources }
  return IntegrationGate.parse({
    ...command,
    schema: 1,
    id,
    project: 'invoice-toy',
    actor: 'local-reviewer',
    action: 'integrate',
    risk: 'local',
    commandHash: createHash('sha256').update(JSON.stringify(command)).digest('hex'),
    expiresAt: at + approvalLifetimeMs,
  })
}

export function replayPlan(events: PlanEvent[]): Plan {
  const seed = events[0]
  requirePlan(seed?.kind === 'planned' && same(validateGraph(seed.graph), invoiceGraph))
  const plan: Plan = { seed, reviews: [], pending: [], status: 'running' }
  let at = seed.at
  for (const event of events.slice(1)) {
    requirePlan(event.at >= at)
    at = event.at
    switch (event.kind) {
      case 'planned':
        throw new Conflict('Duplicate plan')
      case 'reserved':
        requirePlan(plan.status === 'running' && same(event.jobs, nextWave(plan)))
        plan.pending = [...event.jobs]
        plan.status = 'reserved'
        break
      case 'reviewed':
        requirePlan(plan.status === 'reserved' && plan.pending.length === event.reviews.length)
        for (const review of event.reviews) {
          const { task, attempt, parents } = review
          requirePlan(same(plan.pending.shift(), { task, attempt, parents }))
          requirePlan(!plan.reviews.some((r) => r.sha === review.sha))
          council(review)
          plan.reviews.push(review)
        }
        plan.status = event.reviews.some((r) => !r.scope.pass)
          ? 'invalidated'
          : event.reviews.some((r) => !council(r) && r.attempt === 2)
            ? 'exhausted'
            : 'running'
        break
      case 'requested':
        requirePlan(
          plan.status === 'running' &&
            same(event.gate, requestIntegration(plan, event.gate.id, at)),
        )
        plan.gate = event.gate
        plan.status = 'awaiting_approval'
        break
      case 'decided':
        requirePlan(
          plan.status === 'awaiting_approval' &&
            same(plan.gate, event.decision.gate) &&
            at < event.decision.gate.expiresAt,
        )
        plan.decision = event.decision
        plan.status = event.decision.choice === 'approve' ? 'approved' : 'rejected'
        break
      case 'invalidated':
        requirePlan(['running', 'reserved', 'awaiting_approval', 'approved'].includes(plan.status))
        plan.status = 'invalidated'
        break
      case 'integrated':
      case 'conflict':
        requirePlan(plan.status === 'approved')
        plan.status = event.kind
        if (event.kind === 'integrated') plan.integratedSha = event.sha
        break
    }
  }
  return plan
}
