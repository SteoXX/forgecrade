import { randomUUID } from 'node:crypto'
import type { DatabaseSync } from 'node:sqlite'
import {
  IntakeCommand,
  ProjectEvent,
  Registry,
  Registration,
  StoredProject,
  type CheckResult,
} from '@forgecrade/contracts'
import { Conflict, projectState } from '@forgecrade/domain'
import { transaction } from './migrations.js'

export class ProjectJournal {
  constructor(
    private readonly db: DatabaseSync,
    private readonly clock: () => number,
  ) {}
  list(root: string) {
    return Registry.parse(
      this.db.prepare('SELECT id,name FROM project_registry WHERE root=? ORDER BY name').all(root),
    )
  }
  register(root: string, identity: string, input: Registration) {
    const { key, name } = Registration.parse(input)
    return transaction(this.db, 'IMMEDIATE', () => {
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
    const row = this.db
      .prepare('SELECT id,name,identity,at FROM project_registry WHERE root=? AND id=?')
      .get(root, id)
    if (!row) throw new Conflict('Project unavailable')
    const entry = StoredProject.parse(row)
    const events = this.db
      .prepare('SELECT version,at,body FROM project_events WHERE project=? ORDER BY version')
      .all(id)
      .map(({ version, at, body }) => {
        if (typeof body !== 'string') throw new Conflict('Invalid journal')
        return ProjectEvent.parse({ version, at, data: JSON.parse(body) })
      })
    return { entry, events, state: projectState(entry, events) }
  }
  private append(root: string, data: ProjectEvent['data']) {
    const { entry, events } = this.read(root, data.project)
    const event = ProjectEvent.parse({ version: events.length + 2, at: this.clock(), data })
    const next = projectState(entry, [...events, event])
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
  command(root: string, input: IntakeCommand, check: () => void) {
    const cmd = IntakeCommand.parse(input)
    return transaction(this.db, 'IMMEDIATE', () => {
      const previous = this.db.prepare('SELECT body FROM project_events WHERE key=?').get(cmd.key)
      if (previous) {
        if (previous.body !== JSON.stringify(cmd)) throw new Conflict('Key conflict')
        this.read(root, cmd.project)
        return undefined
      }
      check()
      return this.append(root, cmd)
    })
  }
  finish(root: string, project: string, run: string, authorization: string, result: CheckResult) {
    transaction(this.db, 'IMMEDIATE', () =>
      this.append(root, { action: 'result', project, run, authorization, result }),
    )
  }
}
