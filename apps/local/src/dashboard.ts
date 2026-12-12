import { Dashboard, InvoiceChange, TaskView, type PlanEvent } from '@forgecrade/contracts'
import { replayPlan } from '@forgecrade/domain'
import type { InvoiceRepository } from '@forgecrade/runtime'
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

export function dashboard(task: TaskService, journal: PlanJournal, git: InvoiceRepository) {
  const planner = new Planner(journal, git)
  // Historical evidence by immutable revision. Decisions always recheck live Git via Planner.
  const changes = new Map<string, InvoiceChange>()
  function readPlan() {
    const events = journal.events()
    if (!events.length) return null
    const plan = replayPlan(events)
    const { seed, paused, turns, status, pending, gate, hold, limit, integratedSha } = plan
    const reviews = plan.reviews.map((review) => {
      if (review.scope.pass && !changes.has(review.sha)) {
        try {
          changes.set(review.sha, InvoiceChange.parse(git.change(plan, review)))
        } catch {
          // A missing object does not hide the rest of the journal.
        }
      }
      return { ...review, change: changes.get(review.sha) ?? null }
    })
    return {
      seed,
      paused,
      turns,
      status,
      pending,
      gate,
      hold,
      limit,
      integratedSha,
      reviews,
      log: events.map(logEntry).slice(-40),
    }
  }
  return {
    read() {
      const { events } = TaskView.parse(task.read())
      return Dashboard.parse({
        schema: 1,
        task: {
          events: events.map(({ sequence, at, status }) => ({ sequence, at, status })),
          review: events.find((e) => e.status === 'awaiting_approval') ?? null,
        },
        plan: readPlan(),
      })
    },
    decide(input: unknown) {
      return planner.decide(input).status
    },
  }
}
