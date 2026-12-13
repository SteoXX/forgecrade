import type { DatabaseSync } from 'node:sqlite'
import { PlanEvent } from '@forgecrade/contracts'
import { replayPlan, type Plan } from '@forgecrade/domain'
import { transaction } from './migrations.js'

// One synthetic run. The event count fences old workers, including after a restart.
export class PlanJournal {
  constructor(
    private readonly db: DatabaseSync,
    private readonly clock: () => number,
  ) {}
  events() {
    return this.db
      .prepare('SELECT sequence,body FROM plan_events ORDER BY sequence')
      .all()
      .map(({ sequence, body }, i) => {
        if (sequence !== i + 1 || typeof body !== 'string') throw new Error('Invalid plan history')
        return PlanEvent.parse(JSON.parse(body))
      })
  }
  change(
    make: (
      plan: Plan | undefined,
      now: () => number,
      version: number,
    ) => PlanEvent | PlanEvent[] | null,
  ) {
    return transaction(this.db, 'IMMEDIATE', () => {
      const events = this.events()
      const version = events.length
      const current = version ? replayPlan(events) : undefined
      const change = make(current, this.clock, version)
      if (!change) return { plan: current, version, appended: false }
      const added = PlanEvent.array()
        .min(1)
        .parse(Array.isArray(change) ? change : [change])
      const plan = replayPlan([...events, ...added])
      const insert = this.db.prepare('INSERT INTO plan_events(sequence,body) VALUES(?,?)')
      for (const [i, event] of added.entries()) insert.run(version + i + 1, JSON.stringify(event))
      return { plan, version: version + added.length, appended: true }
    })
  }
}
