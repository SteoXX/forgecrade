import { createHash } from 'node:crypto'
import { lstatSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { DatabaseSync } from 'node:sqlite'
import { readProject } from './projects.js'
import {
  StoredProject,
  Registration,
  ProjectId,
  BackupSummary,
  OperationReceipts,
  TaskReceipts,
} from '@forgecrade/contracts'
import { replayPlan } from '@forgecrade/domain'
import { Journal, digest } from './journal.js'
import { schemaVersion, transaction } from './migrations.js'
import { PlanJournal } from './plan.js'
import { projection } from './projection.js'

function inspect(db: DatabaseSync) {
  if (
    db.prepare('PRAGMA integrity_check').get()?.integrity_check !== 'ok' ||
    db.prepare('PRAGMA foreign_key_check').all().length
  )
    throw new Error('Invalid SQLite snapshot')
  const projects = db
    .prepare('SELECT DISTINCT project FROM runs ORDER BY project')
    .all()
    .map((row) => projection(db, ProjectId.parse(row.project)))
  const task = new Journal(db, Date.now).read()
  const events = new PlanJournal(db, Date.now).events()
  const plan = events.length ? replayPlan(events) : undefined
  const receipts = OperationReceipts.parse(
    db.prepare('SELECT * FROM operations ORDER BY project,key').all(),
  )
  const keys = TaskReceipts.parse(
    db.prepare('SELECT key,hash FROM task_events ORDER BY sequence').all(),
  )
  const registry = StoredProject.extend({
    root: Registration.shape.root,
    key: Registration.shape.key,
  })
    .array()
    .parse(db.prepare('SELECT * FROM project_registry ORDER BY id').all())
  const intake = registry.map(({ root, id }) => readProject(db, root, id))
  return BackupSummary.parse({
    version: schemaVersion(db),
    fingerprint: digest(
      JSON.stringify({ projects, task, events, receipts, keys, registry, intake }),
    ),
    runs: projects.flatMap((p) =>
      p.runs.map((r) => ({ project: p.projectId, run: r.runId, status: r.status })),
    ),
    task: task.events.at(-1)?.status ?? null,
    plan: plan
      ? { run: plan.seed.run, status: plan.status, paused: plan.paused, turns: plan.turns }
      : null,
  })
}

function checksum(data: Buffer) {
  return createHash('sha256').update(data).digest('hex')
}

// Only fresh private directories. No user-supplied destination and no live restore.
export function temporaryBackup(db: DatabaseSync, path: string) {
  const root = mkdtempSync(join(tmpdir(), 'forge-backup-'))
  const file = join(root, 'snapshot.sqlite')
  const dispose = () => rmSync(root, { recursive: true, force: true })
  try {
    const expected = transaction(db, 'IMMEDIATE', () => {
      const snapshot = inspect(db)
      // A second reader includes the committed WAL while the first connection excludes writers.
      const source = new DatabaseSync(path, { readOnly: true })
      try {
        source.prepare('VACUUM INTO ?').run(file)
      } finally {
        source.close()
      }
      return snapshot
    })
    const hash = checksum(readFileSync(file))
    function restore() {
      const info = lstatSync(file)
      if (!info.isFile() || info.nlink !== 1) throw new Error('Invalid backup')
      const data = readFileSync(file)
      if (checksum(data) !== hash) throw new Error('Backup checksum mismatch')
      const copy = join(mkdtempSync(join(root, 'restore-')), 'state.sqlite')
      writeFileSync(copy, data, { mode: 0o600, flag: 'wx', flush: true })
      const restored = new DatabaseSync(copy, { readOnly: true })
      try {
        const actual = inspect(restored)
        if (JSON.stringify(actual) !== JSON.stringify(expected))
          throw new Error('Snapshot mismatch')
        return actual
      } finally {
        restored.close()
      }
    }
    return { file, restore, dispose }
  } catch (error) {
    dispose()
    throw error
  }
}

// Reopen the independent SQLite copy, including semantic replay of each journal.
export function inventory(file: string) {
  const db = new DatabaseSync(file, { readOnly: true })
  try {
    const summary = inspect(db)
    const registry = StoredProject.extend({ root: Registration.shape.root })
      .array()
      .parse(db.prepare('SELECT id,name,identity,at,root FROM project_registry ORDER BY id').all())
    const projects = registry.map(({ id, root }) => ({ root, ...readProject(db, root, id).state }))
    const task = new Journal(db, Date.now).read()
    const events = new PlanJournal(db, Date.now).events()
    const invoice = events.length ? replayPlan(events) : undefined
    return { summary, projects, task, invoice }
  } finally {
    db.close()
  }
}
