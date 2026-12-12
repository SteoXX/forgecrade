import type { DatabaseSync } from 'node:sqlite'
import { type ProjectId, Projection, Run } from '@forgecrade/contracts'
export function decode(value: unknown): Run {
  if (typeof value !== 'string') throw new Error('Invalid stored record')
  return Run.parse(JSON.parse(value))
}

export function projection(db: DatabaseSync, project: ProjectId) {
  const runs = db.prepare('SELECT body FROM runs WHERE project=? ORDER BY id DESC').all(project)
  const events = db
    .prepare(
      `SELECT sequence,project AS projectId,run AS runId,version,at,
        kind,status,sha AS baseSha,actor,approval AS approvalId
        FROM audit WHERE project=? ORDER BY sequence DESC`,
    )
    .all(project)
  return Projection.parse({
    source: 'synthetic-fixture',
    projectId: project,
    runs: runs.map((r) => decode(r.body)),
    events,
  })
}
