import {
  Dashboard,
  InvoiceChange,
  TaskView,
  type DashboardStart,
  type PlanEvent,
} from '@forgecrade/contracts'
import { replayPlan } from '@forgecrade/domain'
import type { InvoiceRepository, T3InvoiceRepository } from '@forgecrade/runtime'
import type { PlanJournal } from '@forgecrade/store'
import type { TaskService } from './task.js'
import { Planner } from './plan.js'

function logEntry(event: PlanEvent, index: number) {
  const { at, kind } = event
  const entry = { at, kind, sequence: index + 1 }
  switch (event.kind) {
    case 'controlled':
      return { ...entry, detail: event.command.action }
    case 'decided':
      return { ...entry, detail: event.decision.choice }
    case 'limited':
    case 'stopped':
      return { ...entry, detail: event.reason }
    default:
      return entry
  }
}

export function dashboard(
  task: TaskService,
  journal: PlanJournal,
  git: InvoiceRepository | T3InvoiceRepository,
) {
  const planner = new Planner(journal, git)
  let running: Promise<unknown> | undefined
  const live = 'reviewCandidate' in git
  function launch() {
    running ??= planner
      .run()
      .catch(() => undefined)
      .finally(() => {
        running = undefined
      })
  }
  // Historical evidence by immutable revision. Decisions always recheck live Git via Planner.
  const changes = new Map<string, InvoiceChange>()
  async function readPlan(signal: AbortSignal) {
    const events = journal.events()
    if (!events.length) return null
    const plan = replayPlan(events)
    const { seed, paused, turns, status, pending, gate, hold, limit, integratedSha, candidate } =
      plan
    const reviews = await Promise.all(
      plan.reviews.map(async (review) => {
        if (review.scope.pass && !changes.has(review.sha)) {
          try {
            changes.set(review.sha, InvoiceChange.parse(await git.change(plan, review, signal)))
          } catch {
            signal.throwIfAborted()
            // A missing object does not hide the rest of the journal.
          }
        }
        return { ...review, change: changes.get(review.sha) ?? null }
      }),
    )
    return {
      seed,
      paused,
      turns,
      status,
      pending,
      gate,
      hold,
      limit,
      candidate,
      integratedSha,
      reviews,
      log: events.map(logEntry).slice(-40),
    }
  }
  return {
    start(command: DashboardStart) {
      if (planner.accept(command)) launch()
    },
    recover() {
      if (live && journal.events().length) launch()
    },
    async wait() {
      await running
    },
    async read(signal: AbortSignal) {
      signal.throwIfAborted()
      const { events } = TaskView.parse(task.read())
      return Dashboard.parse({
        schema: 1,
        ...(live && { planner: 't3' }),
        task: {
          events: events.map((e) =>
            e.status === 'failed' ? e : { sequence: e.sequence, at: e.at, status: e.status },
          ),
          review: events.find((e) => e.status === 'awaiting_approval') ?? null,
        },
        plan: await readPlan(signal),
      })
    },
    decide(input: unknown) {
      return planner.decide(input).status
    },
  }
}
