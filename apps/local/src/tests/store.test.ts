import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, readdirSync, rmSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { test, type TestContext } from 'node:test'
import { Decision, Projection, Start, type Run } from '@forgecrade/contracts'
import { Conflict, dispatch } from '@forgecrade/domain'
import { FixturePeer, ThreadReader } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { FixtureService, project } from '../service.js'

const input = Start.parse({
  projectId: project,
  runId: 'run-048',
  key: 'start-048',
  task: 'export-orders',
  baseSha: 'a'.repeat(40),
})
function fixture(t: TestContext) {
  const dir = mkdtempSync(join(tmpdir(), 'forgecrade-store-'))
  const path = join(dir, 'test.sqlite')
  const peers = join(dir, 'peers')
  let now = 1000
  let store = new Store(path, () => now)
  const open = () => new FixtureService(store, new FixturePeer(peers))
  const reopen = () => {
    store.close()
    store = new Store(path, () => now)
    return open()
  }
  t.after(() => {
    store.close()
    rmSync(dir, { recursive: true })
  })
  return {
    path,
    peers,
    get store() {
      return store
    },
    open,
    reopen,
    advance: (to: number) => {
      now = to
    },
  }
}
function choice(run: Run) {
  return Decision.parse({
    projectId: run.projectId,
    runId: run.runId,
    baseSha: run.baseSha,
    key: 'approval-048',
    approvalId: run.approval?.id,
    action: 'record-result',
    actor: 'local-reviewer',
    choice: 'approve',
  })
}
test('real migrations repeat without dropping data, future schema refuses writes', (t) => {
  const f = fixture(t)
  assert.equal(f.store.version, 2)
  const requested = f.store.request(input)
  f.reopen()
  assert.deepEqual(f.store.request({ ...input }), requested)
  assert.equal(f.store.project(project).events.length, 1)
  const db = new DatabaseSync(f.path)
  try {
    assert.equal(db.prepare('PRAGMA journal_mode').get()?.journal_mode, 'wal')
    assert.deepEqual(db.prepare('PRAGMA foreign_key_check').all(), [])
    assert.throws(() => db.exec('DELETE FROM audit'), /append only/)
    db.exec('PRAGMA user_version=999')
    assert.throws(() => new Store(f.path), /Unsupported schema/)
  } finally {
    db.close()
  }
})
test('migration error rolls back all DDL and preserves the previous version', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'forgecrade-migration-'))
  t.after(() => rmSync(dir, { recursive: true }))
  const path = join(dir, 'v0.sqlite')
  const db = new DatabaseSync(path)
  try {
    db.exec('CREATE TABLE audit(sequence INTEGER)')
    assert.throws(() => new Store(path), /already exists/)
    assert.equal(db.prepare('PRAGMA user_version').get()?.user_version, 0)
    assert.equal(db.prepare("SELECT name FROM sqlite_master WHERE name='runs'").get(), undefined)
  } finally {
    db.close()
  }
})
test('a failed audit insert rolls back both the command and its effect', (t) => {
  const f = fixture(t)
  const db = new DatabaseSync(f.path)
  try {
    db.exec(
      "CREATE TRIGGER stop_audit BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT,'synthetic stop'); END",
    )
    assert.throws(() => f.store.request(input), /synthetic stop/)
    assert.equal(f.store.project(project).runs.length, 0)
    assert.equal(db.prepare('SELECT count(*) AS n FROM operations').get()?.n, 0)
    db.exec('DROP TRIGGER stop_audit')
    const queued = f.store.request(input)
    assert.equal(queued.version, 1)
    assert.throws(() => f.store.request({ ...input, key: 'other-key' }), Conflict)
  } finally {
    db.close()
  }
})
test('strict input, stable payload digest and two SQLite clients competing for one dispatch', (t) => {
  const f = fixture(t)
  const other = new Store(f.path)
  t.after(() => other.close())
  assert.throws(() => f.store.request({ ...input, unknown: true }))
  assert.throws(() => f.store.request({ ...input, baseSha: 'short' }))
  assert.throws(() => f.store.request({ ...input, projectId: 'unknown' }))
  const left = f.store.request(input)
  const right = other.request(Object.fromEntries(Object.entries(input).reverse()))
  assert.deepEqual(left, right)
  assert.throws(() => other.request({ ...input, task: 'theme-tokens' }), Conflict)
  const claimed = f.store.claim(left)
  assert.ok(claimed)
  assert.equal(other.claim(right), null)
  assert.throws(() => dispatch(claimed), Conflict)
  assert.equal(other.project(project).events.length, 2)
  f.store.request({ ...input, projectId: 'lumen-demo' })
  assert.equal(f.store.project('lumen-demo').events.length, 1)
  assert.deepEqual(
    f.store.project(project).events.map((e) => e.kind),
    ['dispatched', 'requested'],
  )
})
test('restart between peer effect and receipt recovers one run, one unchanged file and the same approval', (t) => {
  const f = fixture(t)
  const run = f.store.claim(f.store.request(input))
  assert.ok(run)
  const peer = new FixturePeer(f.peers)
  assert.throws(() => peer.submit(run, 'receipt-lost'), /Receipt unavailable/)
  const file = join(f.peers, 'atlas-demo-run-048.json')
  const before = statSync(file, { bigint: true })
  const recovered = f.reopen().start(input)
  assert.equal(recovered.status, 'awaiting_approval')
  assert.deepEqual(f.reopen().start(input), recovered)
  assert.equal(statSync(file, { bigint: true }).mtimeNs, before.mtimeNs)
  assert.equal(readdirSync(f.peers).length, 1)
  assert.equal(f.store.project(project).events.length, 3)
})
test('after dispatch with no receipt or a partial file: pause without re-submission', (t) => {
  const f = fixture(t)
  const peer = new FixturePeer(f.peers)
  let attempts = 0
  const send = peer.submit.bind(peer)
  peer.submit = (r, s) => {
    attempts++
    send(r, s)
  }
  const service = new FixtureService(f.store, peer)
  const first = service.start(input, 'interrupted')
  assert.equal(first.status, 'paused')
  assert.equal(service.start(input).status, 'paused')
  assert.equal(attempts, 1)
  const file = join(f.peers, 'atlas-demo-run-048.json')
  const partial = readFileSync(file)
  assert.deepEqual(f.reopen().start(input), first)
  assert.deepEqual(readFileSync(file), partial)
  const second = { ...input, runId: 'run-049', key: 'start-049' }
  f.store.claim(f.store.request(second))
  assert.equal(f.reopen().start(second).status, 'paused')
  assert.equal(readdirSync(f.peers).length, 1)
})
test('decision is bounded by project, revision, request, actor, action and expiry, consumed once', (t) => {
  const f = fixture(t)
  const run = f.open().start(input)
  const decision = choice(run)
  for (const delta of [
    { baseSha: 'b'.repeat(40) },
    { runId: 'run-999' },
    { projectId: 'lumen-demo' },
    { approvalId: '12345678-0000-4000-8000-0123456789ab' },
    { actor: 'anonymous' },
    { action: 'publish' },
  ]) {
    assert.throws(() => f.store.decide({ ...decision, ...delta }))
  }
  assert.equal(f.store.project(project).events.length, 3)
  const approved = f.store.decide(decision)
  assert.equal(approved.status, 'completed')
  f.reopen()
  assert.deepEqual(f.store.decide(decision), approved)
  assert.throws(() => f.store.decide({ ...decision, choice: 'reject' }), Conflict)
  assert.throws(() => f.store.decide({ ...decision, key: 'another-key' }), Conflict)
  assert.equal(f.store.project(project).events.length, 4)
  assert.equal(f.store.project(project).events[0]?.approvalId, decision.approvalId)
  const fresh = f.open().start({ ...input, key: 'start-052', runId: 'run-052' })
  assert.ok(fresh.approval)
  f.advance(fresh.approval.expiresAt)
  assert.throws(() => f.store.decide({ ...choice(fresh), key: 'late-decision' }), Conflict)
})
test('refusal, peer failure and cancellation are terminal, stale observations cannot overwrite a decision', (t) => {
  const f = fixture(t)
  const service = f.open()
  const run = service.start(input)
  const refused = f.store.decide({ ...choice(run), choice: 'reject' })
  assert.equal(refused.status, 'cancelled')
  assert.deepEqual(f.store.reconcile(run, { kind: 'uncertain' }), refused)
  assert.throws(() => f.store.reconcile(refused, { kind: 'uncertain' }), Conflict)
  for (const [id, status] of [
    ['049', 'failed'],
    ['050', 'cancelled'],
  ] as const) {
    const command = { ...input, runId: 'run-' + id, key: 'start-' + id }
    const result = service.start(command, status)
    assert.equal(result.status, status)
    assert.deepEqual(service.start(command), result)
  }
})
test('capability mismatch, missing, ambiguous or inconsistent snapshots never authorize a new run', (t) => {
  const f = fixture(t)
  const active = f.open().start(input, 'running')
  const peer = new FixturePeer(f.peers)
  const sample = peer.show('', active)
  const row = sample.thread
  const reader = {
    probe: () => peer.probe(),
    list: () => [row],
    show: () => sample,
    worktreeHead: () => input.baseSha,
  }
  assert.throws(
    () => new ThreadReader({ ...reader, probe: () => ({ ...peer.probe(), version: 'unknown' }) }),
  )
  const withoutIdentity = { ...row, projectId: 'lumen-demo' }
  for (const change of [
    { list: () => [] },
    { list: () => [row, row] },
    { list: () => [withoutIdentity] },
    { show: () => null },
    { worktreeHead: () => '' },
    {
      show: () => ({ ...sample, thread: { ...row, status: 'completed', pendingRequestCount: 1 } }),
    },
    { show: () => ({ ...sample, thread: { ...row, branch: 'other' } }) },
  ]) {
    assert.deepEqual(new ThreadReader({ ...reader, ...change }).inspect(active), {
      kind: 'uncertain',
    })
  }
  assert.ok(active.binding)
  assert.equal(
    f.store.reconcile(active, {
      kind: 'observed',
      status: 'completed',
      binding: { ...active.binding, runtimeRunId: 'other' },
    }).status,
    'paused',
  )
  assert.equal(f.reopen().start(input).status, 'running')
})

test('two processes race for a single claim and the winner exits without recording a receipt', async (t) => {
  const f = fixture(t)
  const start = () =>
    new Promise<number | null>((resolve, reject) => {
      const child = spawn(
        process.execPath,
        [fileURLToPath(new URL('./exit-fixture.js', import.meta.url)), dirname(f.path)],
        {
          stdio: 'ignore',
          timeout: 8000,
          env: {},
        },
      )
      child.once('error', reject)
      child.once('close', resolve)
    })
  const results = await Promise.all([start(), start()])
  assert.deepEqual(results.sort(), [0, 17])
  assert.equal(f.store.get(project, input.runId)?.status, 'running')
  const recovered = f.reopen().start(input)
  assert.equal(recovered.status, 'awaiting_approval')
  assert.equal(readdirSync(f.peers).length, 1)
  assert.deepEqual(
    f.store.project(project).events.map((e) => e.kind),
    ['observed', 'dispatched', 'requested'],
  )
  assert.deepEqual(f.reopen().start(input), recovered)
})

test('reject inconsistent projections and incomplete audit history', (t) => {
  const f = fixture(t)
  f.open().start(input)
  const snapshot = f.store.project(project)
  assert.throws(() => Projection.parse({ ...snapshot, events: snapshot.events.slice(1) }))
  assert.throws(() => Projection.parse({ ...snapshot, runs: [...snapshot.runs, ...snapshot.runs] }))
  assert.throws(() =>
    Projection.parse({
      ...snapshot,
      events: snapshot.events.map((e) => ({ ...e, baseSha: 'b'.repeat(40) })),
    }),
  )
  assert.throws(() =>
    Projection.parse({
      ...snapshot,
      events: snapshot.events.map((e) => ({ ...e, projectId: 'lumen-demo' })),
    }),
  )
})
