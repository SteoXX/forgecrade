import { createHash } from 'node:crypto'
import type { DatabaseSync } from 'node:sqlite'
import { TaskCommand, TaskView, taskScope } from '@forgecrade/contracts'
import { Conflict, type Transition } from '@forgecrade/domain'
import { transaction } from './migrations.js'

export function digest(value: string) {
  return createHash('sha256').update(value).digest('hex')
}

// Each append is the durable projection delta, replay cursor, audit record and optional receipt.
export class Journal {
  constructor(
    private readonly db: DatabaseSync,
    private readonly clock: () => number,
  ) {}
  read(): TaskView {
    const rows = this.db.prepare('SELECT sequence,body FROM task_events ORDER BY sequence').all()
    const events = rows.map(({ sequence, body }) => {
      if (typeof body !== 'string') throw new Error('Invalid event')
      const data: unknown = JSON.parse(body)
      if (!data || typeof data !== 'object' || !('sequence' in data) || data.sequence !== sequence)
        throw new Error('Invalid sequence')
      return data
    })
    const view = TaskView.parse({ ...taskScope, schema: 1, events })
    for (const entry of view.events) {
      if (entry.status === 'awaiting_approval' && digest(entry.diff) !== entry.gate.diffHash)
        throw new Error('Invalid evidence')
    }
    return view
  }
  command(raw: unknown, make: (view: TaskView, cmd: TaskCommand, now: () => number) => Transition) {
    const command = TaskCommand.parse(raw)
    const hash = digest(JSON.stringify(command))
    return transaction(this.db, 'IMMEDIATE', () => {
      const view = this.read()
      const receipt = this.db.prepare('SELECT hash FROM task_events WHERE key=?').get(command.key)
      if (receipt) {
        if (receipt.hash !== hash) throw new Conflict('Key conflict')
        return view
      }
      const change = make(view, command, this.clock)
      return this.#append(view, change, this.clock(), command.key, hash)
    })
  }
  advance(sequence: number, make: (now: number) => Transition): TaskView | null {
    return transaction(this.db, 'IMMEDIATE', () => {
      const view = this.read()
      if (view.events.length !== sequence) return null
      const now = this.clock()
      return this.#append(view, make(now), now, null, null)
    })
  }
  #append(view: TaskView, change: Transition, at: number, key: string | null, hash: string | null) {
    const sequence = view.events.length + 1
    const event = { ...change, at, sequence }
    TaskView.parse({ ...view, events: [...view.events, event] })
    this.db
      .prepare('INSERT INTO task_events(sequence,body,key,hash) VALUES(?,?,?,?)')
      .run(sequence, JSON.stringify(event), key, hash)
    return this.read()
  }
}
