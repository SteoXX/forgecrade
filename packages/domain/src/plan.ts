import { createHash } from 'node:crypto'
import {
  approvalLifetimeMs,
  destination,
  Graph,
  IntegrationGate,
  type Job,
  type ModuleId,
  type PlanEvent,
  type PlanLimits,
  type Review,
  PlanSnapshot,
  type PlanState,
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
export const codexInvoiceGraph = validateGraph({
  ...invoiceGraph,
  nodes: invoiceGraph.nodes.filter(({ id }) => id !== 'summary'),
})

export function council(review: Review) {
  requirePlan(review.scope.sha === review.sha && review.arithmetic.sha === review.sha)
  if (review.unchanged) requirePlan(review.attempt === 2 && !review.arithmetic.pass)
  return review.scope.pass && review.arithmetic.pass
}

export const leaseMs = 8_000
export const defaultLimits: PlanLimits = { concurrency: 2, turns: 8, durationMs: 300_000 }
export type Plan = PlanSnapshot

function latest(plan: PlanState, task: ModuleId) {
  return plan.reviews
    .slice()
    .reverse()
    .find((review) => review.task === task)
}

export function nextWave(plan: PlanState) {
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
    if (jobs.length === (plan.seed.limits?.concurrency ?? plan.seed.graph.limit)) break
  }
  return jobs
}

export function requestIntegration(plan: PlanState, id: string, at: number): IntegrationGate {
  const { run, baseSha, graph } = plan.seed
  const candidate = plan.candidate
  if (plan.seed.runtime === 't3') requirePlan(candidate?.pass)
  const sources = graph.nodes.map(({ id }) => {
    const review = latest(plan, id)
    requirePlan(review && council(review))
    const { task, attempt, parents, sha } = review
    return { task, attempt, parents, sha }
  })
  const command = {
    run,
    baseSha,
    destination,
    sources,
    ...(candidate && { candidateSha: candidate.sha }),
  }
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

export function needsReviewer(plan: PlanState) {
  return plan.seed.runtime === 't3' && !plan.candidate && !nextWave(plan).length
}

export function limitReason(plan: PlanState, at: number, jobs = 0) {
  const limits = plan.seed.limits
  if (!limits) return undefined
  if (at - plan.seed.at >= limits.durationMs) return 'duration'
  if (plan.turns + jobs > limits.turns) return 'turns'
  return undefined
}

export function leaseExpired(plan: PlanState, at: number) {
  return !!plan.lease && (at >= plan.lease.expiresAt || !!limitReason(plan, at))
}

export function replayPlan(events: PlanEvent[]): Plan {
  const seed = events[0]
  requirePlan(
    seed?.kind === 'planned' &&
      same(validateGraph(seed.graph), seed.runtime === 't3' ? codexInvoiceGraph : invoiceGraph),
  )
  const controls = new Set<string>()
  const plan: PlanState = {
    paused: false,
    turns: 0,
    seed,
    reviews: [],
    pending: [],
    status: 'running',
  }
  let at = seed.at
  for (const [index, event] of events.entries()) {
    if (!index) continue
    requirePlan(event.at >= at)
    at = event.at
    switch (event.kind) {
      case 'planned':
        throw new Conflict('Duplicate plan')
      case 'dashboard-requested':
        requirePlan(event.command.run === seed.run && !controls.has(event.command.key))
        requirePlan(
          event.command.action === 'start'
            ? index === 1
            : event.command.action === 'cancel'
              ? seed.runtime === 't3'
              : !!plan.hold,
        )
        controls.add(event.command.key)
        break
      case 'candidate-reserved':
        requirePlan(
          plan.status === 'running' &&
            !plan.paused &&
            needsReviewer(plan) &&
            !limitReason(plan, at, 1) &&
            event.lease.token === index + 1,
        )
        plan.turns++
        delete plan.hold
        plan.lease = { ...event.lease, expiresAt: at + leaseMs }
        plan.status = 'reserved'
        break
      case 'unconfirmed':
        requirePlan(seed.runtime === 't3' && plan.lease?.token === event.token)
        delete plan.lease
        plan.hold = 'unconfirmed'
        break
      case 'controlled': {
        const { run, key, action } = event.command
        requirePlan(run === seed.run && !controls.has(key))
        controls.add(key)
        requirePlan(['running', 'reserved', 'awaiting_approval'].includes(plan.status))
        if (action === 'cancel') {
          plan.status =
            plan.lease || (seed.runtime === 't3' && plan.status === 'reserved')
              ? 'cancelling'
              : 'cancelled'
          plan.paused = false
        } else {
          requirePlan(plan.paused === (action === 'resume'))
          plan.paused = action === 'pause'
        }
        break
      }
      case 'heartbeat':
        requirePlan(
          plan.status === 'reserved' &&
            plan.lease?.token === event.token &&
            at < plan.lease.expiresAt &&
            !limitReason(plan, at),
        )
        plan.lease.expiresAt = at + leaseMs
        break
      case 'reclaimed':
        requirePlan(
          seed.runtime === 't3' &&
            plan.status === 'reserved' &&
            !plan.lease &&
            !plan.paused &&
            !limitReason(plan, at) &&
            event.lease.token === index + 1,
        )
        delete plan.hold
        plan.lease = { ...event.lease, expiresAt: at + leaseMs }
        break
      case 'stopped':
        requirePlan(
          plan.lease?.token === event.token ||
            (plan.status === 'cancelling' &&
              !plan.lease &&
              event.reason === 'cancel' &&
              event.token === index + 1),
        )
        if (event.reason === 'cancel') {
          requirePlan(plan.status === 'cancelling')
          delete plan.hold
          plan.status = 'cancelled'
        } else {
          requirePlan(plan.status === 'reserved')
          if (event.reason === 'expired') requirePlan(plan.lease && at >= plan.lease.expiresAt)
          plan.hold = event.reason
        }
        delete plan.lease
        break
      case 'limited':
        requirePlan(!plan.lease && (plan.status === 'running' || plan.status === 'reserved'))
        requirePlan(
          limitReason(
            plan,
            at,
            plan.status === 'running' ? (needsReviewer(plan) ? 1 : nextWave(plan).length) : 0,
          ) === event.reason,
        )
        plan.status = 'budget_exhausted'
        plan.limit = event.reason
        break
      case 'reserved':
        requirePlan(plan.status === 'running' && !plan.paused && same(event.jobs, nextWave(plan)))
        if (event.lease) {
          requirePlan(!limitReason(plan, at, event.jobs.length))
          requirePlan(event.lease.token === index + 1)
          plan.lease = { ...event.lease, expiresAt: at + leaseMs }
        } else requirePlan(!seed.limits)
        plan.turns += event.jobs.length
        plan.pending = [...event.jobs]
        plan.status = 'reserved'
        break
      case 'reviewed':
        requirePlan(
          plan.status === 'reserved' &&
            !leaseExpired(plan, at) &&
            plan.pending.length === event.reviews.length,
        )
        delete plan.lease
        delete plan.hold
        for (const review of event.reviews) {
          const { task, attempt, parents } = review
          requirePlan(same(plan.pending.shift(), { task, attempt, parents }))
          requirePlan(!plan.reviews.some((r) => r.sha === review.sha))
          requirePlan(seed.runtime === 't3' ? !!review.turn : !review.turn)
          council(review)
          plan.reviews.push(review)
        }
        plan.status = event.reviews.some((r) => !r.scope.pass)
          ? 'invalidated'
          : event.reviews.some((r) => !council(r) && r.attempt === 2)
            ? 'exhausted'
            : 'running'
        break
      case 'candidate-reviewed':
        // Historical journals predate the reviewer lease. Count that turn on replay too.
        if (plan.status === 'running') {
          requirePlan(
            !seed.reviewerLease &&
              !events.slice(0, index).some((e) => e.kind === 'candidate-reserved'),
          )
          plan.turns++
        } else {
          requirePlan(
            plan.status === 'reserved' &&
              plan.lease &&
              !plan.pending.length &&
              !leaseExpired(plan, at),
          )
          delete plan.lease
          plan.status = 'running'
        }
        requirePlan(
          seed.runtime === 't3' &&
            plan.status === 'running' &&
            !plan.candidate &&
            !nextWave(plan).length &&
            event.review.sha === latest(plan, 'total')?.sha &&
            event.review.turn.inputSha === event.review.sha &&
            plan.reviews.every((review) => review.turn?.threadId !== event.review.turn.threadId),
        )
        delete plan.hold
        plan.candidate = event.review
        if (!event.review.pass) plan.status = 'invalidated'
        break
      case 'candidate-paused':
        requirePlan(seed.runtime === 't3' && plan.status === 'running' && !plan.candidate)
        plan.hold = 'uncertain'
        break
      case 'requested':
        requirePlan(
          plan.status === 'running' &&
            !plan.paused &&
            (!seed.limits || !limitReason(plan, at)) &&
            same(event.gate, requestIntegration(plan, event.gate.id, at)),
        )
        plan.gate = event.gate
        plan.status = 'awaiting_approval'
        break
      case 'decided':
        requirePlan(
          plan.status === 'awaiting_approval' &&
            !plan.paused &&
            same(plan.gate, event.decision.gate) &&
            at < event.decision.gate.expiresAt,
        )
        if (event.snapshot) plan.snapshot = event.snapshot
        plan.decision = event.decision
        plan.status = event.decision.choice === 'approve' ? 'approved' : 'rejected'
        break
      case 'invalidated':
        requirePlan(!leaseExpired(plan, at))
        requirePlan(['running', 'reserved', 'awaiting_approval', 'approved'].includes(plan.status))
        delete plan.lease
        plan.status = 'invalidated'
        break
      case 'integrated':
      case 'conflict':
        requirePlan(plan.status === 'approved')
        plan.status = event.kind
        if (event.kind === 'integrated') {
          requirePlan(!plan.gate?.candidateSha || event.sha === plan.gate.candidateSha)
          plan.integratedSha = event.sha
        }
        break
    }
  }
  return PlanSnapshot.parse(plan)
}
