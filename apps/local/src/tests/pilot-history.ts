import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { join } from 'node:path'
import { readFileSync, readdirSync } from 'node:fs'
import { RestoreReport, SnapshotRequest } from '@forgecrade/contracts'
import { inventory } from '@forgecrade/store'
import { pilotBase, pilotBranch } from '../pilot-base.js'

function digest(file: string) {
  return createHash('sha256').update(readFileSync(file)).digest('hex')
}

// Compare a historical, bare restore with the live journal's redacted
// projection. Never start the restored copy or check out its files.
export function checkPilotHistory(
  state: string,
  run: string,
  sha: string,
  ref: string,
  command: (...args: string[]) => string,
  git: (...args: string[]) => string,
) {
  const db = join(state, 'state.sqlite')
  const fingerprint = digest(db)
  const before = command('pilot-audit')
  const audit = JSON.parse(before)
  assert.equal(audit.remaining, 7)
  assert.equal(audit.runs.length, 1)
  const row = audit.runs[0]
  assert.equal(row.run, run)
  assert.equal(row.candidate, sha)
  assert.equal(row.decision, 'approve')
  assert.equal(row.recordedRef, ref)
  assert.equal(row.status, 'delivered')
  assert.equal(row.unconfirmed, 0)
  assert.equal(row.attempts.length, 4)
  assert.equal(row.peakReservations, 2)
  assert.equal(row.plannerReservations, 1)
  assert.equal(row.repairs, 0)
  assert.equal(digest(db), fingerprint)
  const id = SnapshotRequest.shape.digest.parse(JSON.parse(command('snapshot', 'pilot')).digest)
  const archive = join(state, 'snapshots', id)
  const files = () =>
    readdirSync(archive)
      .sort()
      .map((file) => [file, digest(join(archive, file))])
  const original = files()
  assert.equal(digest(join(archive, 'manifest.json')), id)
  const checkpoint = digest(db)
  const restore = () => RestoreReport.parse(JSON.parse(command('restore', 'pilot', id)))
  const report = restore()
  assert.equal(report.digest, id)
  assert.equal(report.unresolved, 0)
  assert.equal(report.projects, 1)
  assert.equal(report.receipts, 0)
  assert.equal(report.repositories, 1)
  const restored = join(state, 'restored', report.folder)
  const history = join(restored, 'HISTORY.json')
  const read = () => readFileSync(history, 'utf8')
  const first = read()
  assert.deepEqual(JSON.parse(first), report)
  const copy = join(restored, 'state.sqlite')
  assert.equal(digest(copy), digest(join(archive, 'state.sqlite')))
  const manifest = JSON.parse(readFileSync(join(archive, 'manifest.json'), 'utf8'))
  assert.equal(inventory(copy).summary.fingerprint, manifest.fingerprint)
  const repo = join(restored, 'workflows', run, 'repo.git')
  const inspect = (...args: string[]) => git('--git-dir=' + repo, ...args).trim()
  assert.equal(inspect('rev-parse', '--is-bare-repository'), 'true')
  assert.equal(
    inspect('for-each-ref', '--format=%(refname)', 'refs/heads'),
    'refs/heads/' + pilotBranch,
  )
  assert.equal(inspect('rev-parse', pilotBranch), pilotBase)
  assert.equal(inspect('rev-parse', ref), sha)
  assert.equal(inspect('remote'), '')
  assert.equal(inspect('diff', '--name-only', pilotBase, sha), 'index.mjs\nindex.test.mjs')
  for (const file of ['index.mjs', 'index.test.mjs'])
    assert.equal(git('--git-dir=' + repo, 'show', sha + ':' + file), git('show', sha + ':' + file))
  assert.notEqual(restore().folder, report.folder)
  assert.equal(read(), first)
  assert.deepEqual(files(), original)
  assert.equal(command('pilot-audit'), before)
  assert.equal(digest(db), checkpoint)
  return {
    digest: id,
    restores: 2,
    peakReservations: row.peakReservations,
    attempts: row.attempts.length,
    qaMs: row.attempts.find((a: { role: string }) => a.role === 'qa')?.durationMs,
    unresolved: report.unresolved,
  }
}
