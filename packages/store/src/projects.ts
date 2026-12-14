import { isDeepStrictEqual } from 'node:util'
import { randomUUID, randomInt } from 'node:crypto'
import type { DatabaseSync } from 'node:sqlite'
import {
  IntakeCommand,
  ProjectEvent,
  Registry,
  Registration,
  StoredProject,
  type CheckResult,
  type WorkStep,
  type WorkResolution,
  type SuggestionResult,
} from '@forgecrade/contracts'
import { Conflict, projectState, plannerContext } from '@forgecrade/domain'
import { transaction } from './migrations.js'

export class ProjectJournal {
  constructor(
    private readonly db: DatabaseSync,
    private readonly clock: () => number,
    readonly databasePath: string,
  ) {}
  list(root: string) {
    return Registry.parse(
      this.db.prepare('SELECT id,name FROM project_registry WHERE root=? ORDER BY name').all(root),
    )
  }
  register(root: string, identity: string, input: Registration) {
    const { key, name } = Registration.parse(input)
    return this.write(() => {
      const found = this.db
        .prepare('SELECT id,root,identity,name FROM project_registry WHERE key=?')
        .get(key)
      if (found) {
        if (
          found.root !== root ||
          found.name !== name ||
          found.identity !== identity ||
          typeof found.id !== 'string'
        )
          throw new Conflict('Key conflict')
        return found.id
      }
      const id = randomUUID()
      const added = this.db
        .prepare(
          'INSERT OR IGNORE INTO project_registry(id,root,name,identity,at,key) VALUES(?,?,?,?,?,?)',
        )
        .run(id, root, name, identity, this.clock(), key)
      if (!added.changes) throw new Conflict('Already registered')
      return id
    })
  }
  read(root: string, id: string) {
    return readProject(this.db, root, id)
  }
  now() {
    return this.clock()
  }
  suggested(root: string, data: SuggestionResult) {
    return this.write(() => {
      const { events, state } = this.read(root, data.project)
      const prior = events.find((e) => e.data.action === 'suggested' && e.data.run === data.run)
      if (prior) {
        if (!isDeepStrictEqual(prior.data, data)) throw new Conflict('Different planner outcome')
        return state
      }
      return this.append(root, data)
    })
  }
  step(root: string, project: string, run: string, make: (at: number) => WorkStep['step']) {
    return this.write(() => {
      const at = this.clock()
      return this.append(root, { action: 'step', project, run, step: make(at) }, at)
    })
  }
  private append(root: string, data: ProjectEvent['data'], at = this.clock()) {
    const { entry, events } = this.read(root, data.project)
    const event = ProjectEvent.parse({ version: events.length + 2, at, data })
    const next = projectState({ ...entry, root }, [...events, event])
    this.db
      .prepare('INSERT INTO project_events(project,version,at,key,body) VALUES(?,?,?,?,?)')
      .run(
        data.project,
        event.version,
        event.at,
        'key' in data ? data.key : null,
        JSON.stringify(event.data),
      )
    return next
  }
  replayed(cmd: IntakeCommand) {
    const previous = this.db.prepare('SELECT body FROM project_events WHERE key=?').get(cmd.key)
    if (!previous) return false
    if (typeof previous.body !== 'string') throw new Conflict('Key conflict')
    if (cmd.action === 'suggest') {
      const data = ProjectEvent.shape.data.parse(JSON.parse(previous.body))
      if (!('reservation' in data)) throw new Conflict('Key conflict')
      const { reservation: _reservation, ...original } = data
      if (!isDeepStrictEqual(original, cmd)) throw new Conflict('Key conflict')
    } else if (cmd.action === 'compose') {
      const data = ProjectEvent.shape.data.parse(JSON.parse(previous.body))
      if (!('resolution' in data)) throw new Conflict('Key conflict')
      const { resolution: _resolution, ...original } = data
      if (!isDeepStrictEqual(original, cmd)) throw new Conflict('Key conflict')
    } else if (previous.body !== JSON.stringify(cmd)) throw new Conflict('Key conflict')
    return true
  }
  command(root: string, input: IntakeCommand, check: () => void, resolution?: WorkResolution) {
    const cmd = IntakeCommand.parse(input)
    return this.write(() => {
      if (this.replayed(cmd)) {
        this.read(root, cmd.project)
        return undefined
      }
      check()
      if (cmd.action === 'suggest') {
        const { entry, state } = this.read(root, cmd.project)
        const run = state.runs.find((r) => r.id === cmd.run)
        if (!run) throw new Conflict('Missing request')
        return this.append(root, {
          ...cmd,
          reservation: {
            role: 'suggest',
            version: 2,
            turns: 1,
            id: randomUUID(),
            token: randomInt(1, 2147483647),
            context: plannerContext({ ...entry, root }, run, cmd),
          },
        })
      }
      if (cmd.action === 'compose') {
        if (!resolution) throw new Conflict('Missing proposal')
        return this.append(root, { ...cmd, resolution })
      }
      if (cmd.action === 'launch' && !cmd.plan.binding) throw new Conflict('Historical plan')
      return this.append(root, cmd)
    })
  }
  finish(root: string, project: string, run: string, authorization: string, result: CheckResult) {
    this.write(() => {
      const prior = this.read(root, project).state.runs.find((r) => r.id === run)
      if (prior?.authorization === authorization && isDeepStrictEqual(prior.result, result)) return
      this.append(root, { action: 'result', project, run, authorization, result })
    })
  }
  // Writer contention must not stall other local flows. Only result receipts retry.
  private write<T>(commit: () => T) {
    const timeout = this.db.prepare('PRAGMA busy_timeout').get()?.timeout
    if (typeof timeout !== 'number') throw new Error('Missing timeout')
    this.db.exec('PRAGMA busy_timeout=0')
    try {
      return transaction(this.db, 'IMMEDIATE', commit)
    } finally {
      this.db.exec('PRAGMA busy_timeout=' + timeout)
    }
  }
}

export function readProject(db: DatabaseSync, root: string, id: string) {
  const row = db
    .prepare('SELECT id,name,identity,at FROM project_registry WHERE root=? AND id=?')
    .get(root, id)
  if (!row) throw new Conflict('Project unavailable')
  const entry = StoredProject.parse(row)
  const events = db
    .prepare('SELECT version,at,key,body FROM project_events WHERE project=? ORDER BY version')
    .all(id)
    .map(({ version, at, key, body }) => {
      if (typeof body !== 'string') throw new Conflict('Invalid journal')
      const event = ProjectEvent.parse({ version, at, data: JSON.parse(body) })
      if (key !== ('key' in event.data ? event.data.key : null))
        throw new Conflict('Inconsistent event key')
      return event
    })
  return { entry, events, state: projectState({ ...entry, root }, events) }
}
