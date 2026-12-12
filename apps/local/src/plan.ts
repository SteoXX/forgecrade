import { randomUUID } from 'node:crypto'
import { IntegrationDecision, Scenario, type PlanEvent, type Review } from '@forgecrade/contracts'
import {
  Conflict,
  invoiceGraph,
  nextWave,
  requestIntegration,
  same,
  type Plan,
} from '@forgecrade/domain'
import type { InvoiceRepository } from '@forgecrade/runtime'
import type { PlanJournal } from '@forgecrade/store'

type Repository = Pick<
  InvoiceRepository,
  'provision' | 'verify' | 'target' | 'prepare' | 'compute' | 'commit' | 'review' | 'integrate'
>

function required(plan: Plan | undefined) {
  if (!plan) throw new Conflict('Missing plan')
  return plan
}

export class Planner {
  constructor(
    private readonly journal: PlanJournal,
    private readonly git: Repository,
  ) {}

  async run(input: unknown = 'standard'): Promise<Plan> {
    const scenario = Scenario.parse(input)
    const initial = this.journal.change((plan, now) => {
      if (plan) {
        if (plan.seed.scenario !== scenario) throw new Conflict('Existing run')
        return null
      }
      return {
        kind: 'planned',
        at: now(),
        graph: invoiceGraph,
        run: randomUUID(),
        baseSha: this.git.provision(),
        scenario,
      }
    })
    let plan = required(initial.plan)
    if (plan.status === 'approved') return this.#settle()
    if (plan.status === 'reserved') plan = this.#collect(initial.version)
    while (plan.status === 'running') {
      const claim = this.journal.change((current, now) => {
        if (current?.status !== 'running') return null
        if (!this.#valid(current)) return { kind: 'invalidated', at: now() }
        const jobs = nextWave(current)
        const at = now()
        return jobs.length
          ? { kind: 'reserved', jobs, at }
          : { kind: 'requested', at, gate: requestIntegration(current, randomUUID(), at) }
      })
      const wave = required(claim.plan)
      if (!claim.appended || wave.status !== 'reserved') return wave
      // Only the process that appended this reservation may create or write worktrees.
      // No lease takeover: an uncertain effect blocks this wave until proven complete.
      try {
        this.journal.change((_, __, version) => {
          if (version !== claim.version) throw new Conflict('Lost reservation')
          for (const job of wave.pending) this.git.prepare(job)
          return null
        })
        const values = await Promise.allSettled(
          wave.pending.map((job) => this.git.compute(wave, job)),
        )
        this.journal.change((current, now, version) => {
          if (!current || version !== claim.version) return null
          if (!this.#valid(current)) return { kind: 'invalidated', at: now() }
          for (const [i, result] of values.entries()) {
            const job = current.pending[i]
            if (job && result.status === 'fulfilled') this.git.commit(current, job, result.value)
          }
          return null
        })
      } catch {
        // A worker may already have committed. Inspect the worktrees without retrying.
      }
      plan = this.#collect(claim.version)
    }
    return plan
  }
  #valid(plan: Plan) {
    try {
      this.git.verify(plan)
      return !this.git.target()
    } catch {
      return false
    }
  }
  #collect(expected: number) {
    const snapshot = this.journal.change((plan, now, version) => {
      if (!plan || version !== expected || plan.status !== 'reserved') return null
      if (!this.#valid(plan)) return { kind: 'invalidated', at: now() }
      const reviews: Review[] = []
      for (const job of plan.pending) {
        try {
          reviews.push(this.git.review(plan, job))
        } catch {
          // A missing result must not hide a conclusive veto from another worker.
        }
      }
      if (reviews.length !== plan.pending.length) {
        return reviews.some((review) => !review.scope.pass)
          ? { kind: 'invalidated', at: now() }
          : null
      }
      return { kind: 'reviewed', reviews, at: now() }
    })
    return required(snapshot.plan)
  }

  decide(raw: unknown) {
    const decision = IntegrationDecision.parse(raw)
    const result = this.journal.change((plan, now) => {
      if (plan?.decision && same(plan.decision, decision)) return null
      if (plan?.status !== 'awaiting_approval' || !same(plan.gate, decision.gate))
        throw new Conflict('Stale decision')
      const valid = this.#valid(plan)
      const at = now()
      if (!valid || at >= decision.gate.expiresAt) return { kind: 'invalidated', at }
      return { kind: 'decided', decision, at }
    })
    const plan = required(result.plan)
    if (plan.status !== 'approved') return plan
    return this.#settle(result.appended ? result.version : undefined)
  }
  #settle(ownerVersion?: number) {
    const snapshot = this.journal.change((plan, now, version): PlanEvent | null => {
      if (plan?.status !== 'approved') return null
      const result = this.git.integrate(plan, now, version === ownerVersion)
      if (!result) return null
      const at = now()
      if (result === 'conflict' || result === 'invalidated') return { kind: result, at }
      return { kind: 'integrated', sha: result, at }
    })
    return required(snapshot.plan)
  }
}
