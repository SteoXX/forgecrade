import { randomUUID } from 'node:crypto'
import {
  IntegrationDecision,
  Scenario,
  PlanControl,
  PlanLimits,
  type CandidateReview,
  DashboardStart,
  type PlanEvent,
  type Review,
} from '@forgecrade/contracts'
import {
  Conflict,
  codexInvoiceGraph,
  defaultLimits,
  leaseMs,
  limitReason,
  invoiceGraph,
  leaseExpired,
  nextWave,
  needsReviewer,
  requestIntegration,
  same,
  type Plan,
} from '@forgecrade/domain'
import { localOwner, type InvoiceRepository } from '@forgecrade/runtime'
import type { PlanJournal } from '@forgecrade/store'

type Repository = Pick<
  InvoiceRepository,
  | 'assertIdle'
  | 'provision'
  | 'verify'
  | 'target'
  | 'prepare'
  | 'compute'
  | 'commit'
  | 'review'
  | 'integrate'
> & {
  reviewCandidate?: (plan: Plan, signal: AbortSignal, check: () => void) => Promise<CandidateReview>
  recoverPreparation?: (plan: Plan, job: Plan['pending'][number], check: () => void) => void
  publicationDigest?: InvoiceRepository['publicationDigest']
  terminal?: (plan: Plan) => Promise<boolean>
}

function required(plan: Plan | undefined) {
  if (!plan) throw new Conflict('Missing plan')
  return plan
}

export class Planner {
  constructor(
    private readonly journal: PlanJournal,
    private readonly git: Repository,
    private readonly owner = localOwner,
  ) {}

  accept(input: DashboardStart) {
    const command = DashboardStart.parse(input)
    return this.journal.change((plan, now) => {
      const prior = this.journal
        .events()
        .find((e) => 'command' in e && e.command.key === command.key)
      if (prior) {
        if (prior.kind !== 'dashboard-requested' || !same(prior.command, command))
          throw new Conflict('Key conflict')
        return null
      }
      const at = now()
      const receipt: PlanEvent = { kind: 'dashboard-requested', at, command }
      if (command.action === 'cancel') {
        if (
          !this.git.reviewCandidate ||
          plan?.seed.run !== command.run ||
          plan.seed.runtime !== 't3'
        )
          throw new Conflict('Wrong live run')
        const { run } = command
        return [
          receipt,
          {
            kind: 'controlled',
            at,
            command: { key: randomUUID(), run, actor: 'local-reviewer', action: 'cancel' },
          },
        ]
      }
      if (command.action === 'start' && !plan) {
        const live = !!this.git.reviewCandidate
        return [
          {
            kind: 'planned',
            at,
            run: command.run,
            baseSha: this.git.provision(),
            scenario: 'standard',
            graph: live ? codexInvoiceGraph : invoiceGraph,
            limits: defaultLimits,
            ...(live && { runtime: 't3' as const, reviewerLease: true, dispatchVersion: 2 }),
          },
          receipt,
        ]
      }
      if (
        command.action !== 'reconcile' ||
        !this.git.reviewCandidate ||
        plan?.seed.run !== command.run ||
        !plan.hold ||
        !['reserved', 'running', 'cancelling'].includes(plan.status)
      )
        throw new Conflict('Wrong plan command')
      return receipt
    }).appended
  }

  control(raw: unknown) {
    const command = PlanControl.parse(raw)
    const result = this.journal.change((plan, now) => {
      if (!plan || plan.seed.run !== command.run) throw new Conflict('Wrong run')
      const prior = this.journal
        .events()
        .find((e) => e.kind === 'controlled' && e.command.key === command.key)
      if (prior?.kind === 'controlled') {
        if (!same(prior.command, command)) throw new Conflict('Key conflict')
        return null
      }
      return { kind: 'controlled', at: now(), command }
    })
    return required(result.plan)
  }

  async run(input: unknown = 'standard', policy?: unknown): Promise<Plan> {
    const scenario = Scenario.parse(input)
    const runtime = this.git.reviewCandidate ? 't3' : undefined
    if (runtime && scenario !== 'standard') throw new Conflict('Unsupported T3 scenario')
    const limits = PlanLimits.parse(policy === undefined ? defaultLimits : policy)
    const initial = this.journal.change((plan, now) => {
      if (plan) {
        if (
          plan.seed.scenario !== scenario ||
          plan.seed.runtime !== runtime ||
          (policy !== undefined && !same(plan.seed.limits, limits))
        )
          throw new Conflict('Existing run')
        return null
      }
      return {
        kind: 'planned',
        at: now(),
        graph: runtime ? codexInvoiceGraph : invoiceGraph,
        ...(runtime && { runtime, reviewerLease: true, dispatchVersion: 2 }),
        run: randomUUID(),
        baseSha: this.git.provision(),
        scenario,
        limits,
      }
    })
    let plan = required(initial.plan)
    if (plan.status === 'approved') return this.#settle()
    if (plan.lease) {
      // Expiry revokes write permission. Only confirmed process exit proves its threads stopped.
      if (!this.owner.exited(plan.lease.pid)) return plan
      plan = await this.#stop(plan.lease.token, 'interrupted')
    }
    if (plan.status === 'cancelling') return this.#stop(undefined, 'uncertain')
    if (
      plan.status === 'reserved' &&
      plan.hold === 'unconfirmed' &&
      !(await this.git.terminal?.(plan).catch(() => false))
    )
      return plan
    if (plan.status === 'reserved' && plan.pending.length) plan = this.#collect()
    if (runtime && plan.status === 'reserved' && !plan.lease && !plan.paused) {
      const claim = this.journal.change((current, now, version) => {
        const at = now()
        if (current?.status !== 'reserved' || current.lease || current.paused) return null
        if (limitReason(current, at)) return { kind: 'limited', reason: 'duration', at }
        return { kind: 'reclaimed', at, lease: { pid: this.owner.pid, token: version + 1 } }
      })
      if (claim.appended && claim.plan?.lease)
        plan = await this.#execute(claim.plan.lease.token, true)
      else plan = required(claim.plan)
    }
    while (plan.status === 'running' && !plan.paused) {
      const claim = this.journal.change((current, now, version) => {
        if (current?.status !== 'running' || current.paused) return null
        if (!this.#valid(current)) return { kind: 'invalidated', at: now() }
        const jobs = nextWave(current)
        const at = now()
        const reviewer = needsReviewer(current)
        const reason = limitReason(current, at, reviewer ? 1 : jobs.length)
        if (reason) return { kind: 'limited', reason, at }
        if (reviewer)
          return {
            kind: 'candidate-reserved',
            at,
            lease: { token: version + 1, pid: this.owner.pid },
          }
        return jobs.length
          ? { kind: 'reserved', jobs, at, lease: { token: version + 1, pid: this.owner.pid } }
          : { kind: 'requested', at, gate: requestIntegration(current, randomUUID(), at) }
      })
      const wave = required(claim.plan)
      if (!claim.appended || !wave.lease) return wave
      plan = await this.#execute(wave.lease.token)
    }
    return plan
  }

  async #stop(token: number | undefined, fallback: 'uncertain' | 'interrupted') {
    const snapshot = required(this.journal.change(() => null).plan)
    const confirmed = !this.git.terminal || (await this.git.terminal(snapshot).catch(() => false))
    return required(
      this.journal.change((plan, now, version) => {
        if (!plan || plan.lease?.token !== token) return null
        if (!confirmed) return token ? { kind: 'unconfirmed', at: now(), token } : null
        this.git.assertIdle()
        if (!plan.lease)
          return plan.status === 'cancelling'
            ? { kind: 'stopped', at: now(), token: version + 1, reason: 'cancel' }
            : null
        const at = now()
        const reason =
          plan.status === 'cancelling'
            ? 'cancel'
            : at >= plan.lease.expiresAt
              ? 'expired'
              : fallback
        return { kind: 'stopped', token: plan.lease.token, at, reason }
      }).plan,
    )
  }

  async #execute(token: number, recovering = false) {
    const controller = new AbortController()
    const active = (plan: Plan | undefined, at: number): plan is Plan =>
      plan?.status === 'reserved' &&
      plan.lease?.token === token &&
      at < plan.lease.expiresAt &&
      !limitReason(plan, at) &&
      !controller.signal.aborted
    // The IMMEDIATE lock excludes concurrent controls. Recheck elapsed time after Git reads.
    const guard = (plan: Plan, now: () => number) => () => {
      if (!active(plan, now())) throw new Conflict('Lost worker lease')
    }
    const timer = setInterval(() => {
      try {
        this.journal.change((plan, now) => {
          const at = now()
          if (!active(plan, at) || !plan.lease) {
            controller.abort()
            return null
          }
          return plan.lease.expiresAt - at <= leaseMs / 2 ? { kind: 'heartbeat', at, token } : null
        })
      } catch {
        controller.abort()
      }
    }, 50)
    const workers: Promise<string>[] = []
    const beforeDispatch = () => {
      const current = required(
        this.journal.change((plan, now) => {
          if (!active(plan, now()) || plan.paused) throw new Conflict('Lost worker lease')
          return null
        }).plan,
      )
      if (!current.lease) throw new Conflict('Missing worker lease')
      return {
        token,
        expiresAt: Math.min(
          current.lease.expiresAt,
          current.seed.at + (current.seed.limits?.durationMs ?? Infinity),
        ),
      }
    }
    let reviewing = false
    try {
      const snapshot = required(this.journal.change(() => null).plan)
      reviewing = snapshot.pending.length === 0
      if (reviewing) {
        if (snapshot.lease?.token !== token || !this.git.reviewCandidate)
          throw new Conflict('Lost reviewer lease')
        const review = await this.git.reviewCandidate(snapshot, controller.signal, beforeDispatch)
        this.journal.change((plan, now) => {
          if (!active(plan, now())) return null
          if (!this.#valid(plan)) return this.#invalidate(plan, now())
          const at = now()
          return active(plan, at) ? { kind: 'candidate-reviewed', at, review } : null
        })
      } else {
        this.journal.change((plan, now) => {
          if (!active(plan, now())) return null
          for (const job of plan.pending) {
            if (!active(plan, now())) return null
            if (recovering) this.git.recoverPreparation?.(plan, job, guard(plan, now))
            else this.git.prepare(job, guard(plan, now))
          }
          for (const job of plan.pending) {
            if (!active(plan, now())) break
            if (recovering) {
              try {
                this.git.review(plan, job)
                workers.push(Promise.reject(new Conflict('Existing commit')))
                continue
              } catch {
                // Reconcile the original dispatch for this job.
              }
            }
            workers.push(
              this.git.compute(
                plan,
                job,
                controller.signal,
                this.git.reviewCandidate ? beforeDispatch : guard(plan, now),
                recovering,
              ),
            )
          }
          return null
        })
        const values = await Promise.allSettled(workers)
        this.journal.change((plan, now) => {
          if (!active(plan, now())) return null
          if (!this.#valid(plan)) return this.#invalidate(plan, now())
          for (const [i, result] of values.entries()) {
            if (!active(plan, now())) break
            const job = plan.pending[i]
            if (job && result.status === 'fulfilled')
              this.git.commit(plan, job, result.value, guard(plan, now))
          }
          return null
        })
      }
    } catch {
      controller.abort()
      await Promise.allSettled(workers)
    } finally {
      clearInterval(timer)
    }
    const result = reviewing ? required(this.journal.change(() => null).plan) : this.#collect(token)
    if (result.lease?.token !== token) return result
    const stopped = await this.#stop(token, 'uncertain')
    return stopped.status === 'reserved' && stopped.hold !== 'unconfirmed'
      ? this.#checkDuration()
      : stopped
  }

  #checkDuration() {
    return required(
      this.journal.change((plan, now) => {
        if (plan?.status !== 'reserved' || plan.lease) return null
        const at = now()
        return limitReason(plan, at) ? { kind: 'limited', reason: 'duration', at } : null
      }).plan,
    )
  }
  #invalidate(plan: Plan, at: number): PlanEvent | null {
    return leaseExpired(plan, at) ? null : { kind: 'invalidated', at }
  }
  #valid(plan: Plan) {
    try {
      this.git.verify(plan)
      return !this.git.target()
    } catch {
      return false
    }
  }
  #collect(token?: number) {
    const snapshot = this.journal.change((plan, now) => {
      if (plan?.status !== 'reserved' || plan.lease?.token !== token) return null
      if (leaseExpired(plan, now())) return null
      if (!this.#valid(plan)) return this.#invalidate(plan, now())
      const reviews: Review[] = []
      for (const job of plan.pending) {
        try {
          reviews.push(this.git.review(plan, job))
        } catch {
          // A missing result must not hide a conclusive veto from another worker.
        }
      }
      const at = now()
      if (leaseExpired(plan, at)) return null
      if (reviews.length !== plan.pending.length) {
        return reviews.some((review) => !review.scope.pass) ? { kind: 'invalidated', at } : null
      }
      return { kind: 'reviewed', reviews, at }
    })
    const result = required(snapshot.plan)
    return result.status === 'reserved' && !result.lease ? this.#checkDuration() : result
  }

  decide(raw: unknown) {
    const decision = IntegrationDecision.parse(raw)
    const result = this.journal.change((plan, now) => {
      if (plan?.decision && same(plan.decision, decision)) return null
      if (plan?.status !== 'awaiting_approval' || plan.paused || !same(plan.gate, decision.gate))
        throw new Conflict('Stale decision')
      let snapshot: string | undefined
      if (decision.choice === 'approve' && decision.gate.candidateSha) {
        try {
          snapshot = this.git.publicationDigest?.(plan)
        } catch {
          return { kind: 'invalidated', at: now() }
        }
        if (!snapshot) return { kind: 'invalidated', at: now() }
      }
      const valid = this.#valid(plan)
      const at = now()
      if (!valid || at >= decision.gate.expiresAt) return { kind: 'invalidated', at }
      return { kind: 'decided', decision, at, ...(snapshot && { snapshot }) }
    })
    const plan = required(result.plan)
    if (plan.status !== 'approved') return plan
    return this.#settle(result.appended ? result.version : undefined)
  }
  #settle(ownerVersion?: number) {
    const snapshot = this.journal.change((plan, now, version): PlanEvent | null => {
      if (plan?.status !== 'approved') return null
      this.git.assertIdle()
      const result = this.git.integrate(plan, now, version === ownerVersion)
      if (!result) return null
      const at = now()
      if (result === 'conflict' || result === 'invalidated') return { kind: result, at }
      return { kind: 'integrated', sha: result, at }
    })
    return required(snapshot.plan)
  }
}
