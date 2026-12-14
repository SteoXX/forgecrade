export { inventory } from './backup.js'
import { ProjectJournal } from './projects.js'
export { ProjectJournal } from './projects.js'
import { temporaryBackup } from './backup.js'
import { decode, projection } from './projection.js'
import { PlanJournal } from './plan.js'
export { PlanJournal } from './plan.js'
import { Journal } from './journal.js'
export { Journal, digest } from './journal.js'
import { createHash } from 'node:crypto'
import { DatabaseSync } from 'node:sqlite'
import { Decision, ProjectId, type Projection, type Run, Start } from '@forgecrade/contracts'
import {
  Conflict,
  decide,
  dispatch,
  observe,
  requested,
  type Change,
  type Observation,
} from '@forgecrade/domain'
import { migrate, schemaVersion, transaction } from './migrations.js'

export class Store {
  readonly #db: DatabaseSync
  readonly version: number
  readonly journal: Journal
  readonly plans: PlanJournal
  readonly projects: ProjectJournal
  constructor(
    private readonly path: string,
    private readonly clock: () => number = Date.now,
  ) {
    this.#db = new DatabaseSync(path)
    try {
      this.#db.exec('PRAGMA busy_timeout=3000')
      // WAL persists on disk. Reject unknown versions before changing the journal.
      schemaVersion(this.#db)
      this.#db.exec('PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL')
      this.version = migrate(this.#db)
      this.projects = new ProjectJournal(this.#db, clock, path)
      this.plans = new PlanJournal(this.#db, clock)
      this.journal = new Journal(this.#db, clock)
    } catch (error) {
      this.#db.close()
      throw error
    }
  }
  close() {
    this.#db.close()
  }

  get(project: ProjectId, id: string): Run | null {
    const row = this.#db.prepare('SELECT body FROM runs WHERE project=? AND id=?').get(project, id)
    return row ? decode(row.body) : null
  }
  project(scope: ProjectId): Projection {
    const project = ProjectId.parse(scope)
    return transaction(this.#db, 'DEFERRED', () => projection(this.#db, project))
  }
  backup() {
    return temporaryBackup(this.#db, this.path)
  }
  #save(change: Change, previous: Run | null, at: number) {
    const { run, kind } = change
    const { projectId, runId, version, baseSha, status } = run
    const body = JSON.stringify(run)
    if (previous) {
      const update = this.#db
        .prepare('UPDATE runs SET version=?,body=? WHERE project=? AND id=? AND version=?')
        .run(version, body, projectId, runId, previous.version)
      if (update.changes !== 1) throw new Conflict('Concurrent update')
    } else {
      this.#db
        .prepare('INSERT INTO runs(project,id,version,body) VALUES(?,?,?,?)')
        .run(projectId, runId, version, body)
    }
    const actor = kind === 'approved' || kind === 'rejected' ? 'local-reviewer' : 'fixture'
    this.#db
      .prepare(
        `INSERT INTO audit(project,run,version,at,kind,status,sha,actor,approval)
      VALUES(?,?,?,?,?,?,?,?,?)`,
      )
      .run(
        projectId,
        runId,
        version,
        at,
        kind,
        status,
        baseSha,
        actor,
        run.approval?.id ?? previous?.approval?.id ?? null,
      )
    return run
  }
  // Input schemas impose a stable field order before hashing. Never hash the raw HTTP/CLI bytes.
  #command(
    input: Start | Decision,
    op: 'start' | 'decision',
    make: (prior: Run | null, at: number) => Change,
  ): Run {
    const { projectId, runId, key } = input
    const hash = createHash('sha256')
      .update(JSON.stringify([op, input]))
      .digest('hex')
    return transaction(this.#db, 'IMMEDIATE', () => {
      const prior = this.get(projectId, runId)
      // Validate the issuance event, expiry and full history under the same write lock.
      if (op === 'decision') projection(this.#db, projectId)
      const receipt = this.#db
        .prepare('SELECT hash,run FROM operations WHERE project=? AND key=?')
        .get(projectId, key)
      if (receipt) {
        if (receipt.hash !== hash || receipt.run !== runId || !prior)
          throw new Conflict('Idempotency key conflict')
        return prior
      }
      const at = this.clock()
      const run = this.#save(make(prior, at), prior, at)
      this.#db
        .prepare('INSERT INTO operations(project,key,run,hash) VALUES(?,?,?,?)')
        .run(projectId, key, runId, hash)
      return run
    })
  }
  request(raw: unknown) {
    const input = Start.parse(raw)
    return this.#command(input, 'start', (prior) => {
      if (prior) throw new Conflict('Run already exists')
      return requested(input)
    })
  }
  decide(raw: unknown) {
    const input = Decision.parse(raw)
    return this.#command(input, 'decision', (prior, at) => {
      if (!prior) throw new Conflict('Unknown run')
      return decide(prior, input, at)
    })
  }
  // Commit the dispatch marker before crossing the process boundary.
  claim(run: Run): Run | null {
    return transaction(this.#db, 'IMMEDIATE', () => {
      const current = this.get(run.projectId, run.runId)
      if (!current || current.version !== run.version || current.status !== 'queued') return null
      return this.#save(dispatch(current), current, this.clock())
    })
  }
  reconcile(run: Run, observation: Observation): { current: Run; stale: boolean } {
    return transaction(this.#db, 'IMMEDIATE', () => {
      const current = this.get(run.projectId, run.runId)
      if (!current) throw new Conflict('Unknown run')
      if (current.version !== run.version) return { current, stale: true }
      const now = this.clock()
      const change = observe(current, observation, now)
      return { current: change ? this.#save(change, current, now) : current, stale: false }
    })
  }
}
export { PreviewJournal } from './preview.js'
