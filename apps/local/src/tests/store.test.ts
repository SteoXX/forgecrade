import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, readdirSync, rmSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { test, type TestContext } from 'node:test'
import { Binding, Decision, Projection, Start, type Run } from '@forgecrade/contracts'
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
  assert.equal(f.store.version, 4)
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
  f.advance(999)
  assert.throws(() => f.store.decide(decision), Conflict)
  f.advance(1000)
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
  assert.deepEqual(f.store.reconcile(run, { kind: 'uncertain' }), { current: refused, stale: true })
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
  assert.deepEqual(
    f.store.project(project).runs.map((r) => r.status),
    ['cancelled', 'failed', 'cancelled'],
  )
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
    }).current.status,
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

test('a concurrent pause during the single peer write is reconciled before start returns', (t) => {
  const f = fixture(t)
  const other = new Store(f.path, () => 1000)
  t.after(() => other.close())
  const peer = new FixturePeer(f.peers)
  const observer = new FixtureService(other, peer)
  const writer = new FixtureService(f.store, peer)
  const send = peer.submit.bind(peer)
  const list = peer.list.bind(peer)
  const inspected: number[] = []
  peer.list = (run) => {
    inspected.push(run.version)
    return list(run)
  }
  let duringWrite: Run | undefined
  let attempts = 0
  let writes = 0
  peer.submit = (run, scenario) => {
    attempts++
    // B sees A's dispatch marker before the effect exists. No timing assumptions.
    duringWrite = observer.start(input)
    send(run, scenario)
    writes++
  }
  const recovered = writer.start(input)
  assert.equal(duringWrite?.status, 'paused')
  // B sees version 2 first. A re-reads on version 3 after its stale observation.
  assert.deepEqual(inspected, [2, 2, 3])
  assert.equal(recovered.status, 'awaiting_approval')
  assert.equal(attempts, 1)
  assert.equal(writes, 1)
  assert.deepEqual(other.get(project, input.runId), recovered)
  assert.deepEqual(
    other.project(project).events.map((e) => e.kind),
    ['observed', 'uncertain', 'dispatched', 'requested'],
  )
  assert.deepEqual(observer.start(input), recovered)
  assert.deepEqual(inspected, [2, 2, 3])
  assert.equal(attempts, 1)
  assert.equal(readdirSync(f.peers).length, 1)
})

test('a second version conflict returns the durable run without a third peer read', (t) => {
  const f = fixture(t)
  const initial = f.open().start(input, 'running')
  const other = new Store(f.path, () => 1000)
  t.after(() => other.close())
  const peer = new FixturePeer(f.peers)
  const list = peer.list.bind(peer)
  const observer = new FixtureService(other, new FixturePeer(f.peers))
  const versions: number[] = []
  peer.list = (run) => {
    versions.push(run.version)
    if (versions.length === 1) other.reconcile(run, { kind: 'uncertain' })
    if (versions.length === 2) observer.refresh(run)
    return list(run)
  }
  const current = new FixtureService(f.store, peer).refresh(initial)
  assert.deepEqual(versions, [3, 4])
  assert.equal(current.version, 5)
  assert.equal(current.status, 'running')
  assert.deepEqual(other.project(project).runs, [current])
  assert.equal(readdirSync(f.peers).length, 1)
})

test('CLI capabilities require whole options, not similar names', (t) => {
  const f = fixture(t)
  const peer = new FixturePeer(f.peers)
  const profile = peer.probe()
  peer.probe = () => ({
    ...profile,
    listHelp: 'FLAGS\n  --project string    Project id\n  --json    Print JSON',
    showHelp: 'FLAGS\n  --json    Print JSON\n',
  })
  assert.doesNotThrow(() => new ThreadReader(peer))
  for (const delta of [
    { listHelp: '--project-dir --json' },
    { listHelp: '--project --jsonl' },
    { showHelp: 'FLAGS\n  --jsonl' },
    { showHelp: 'DESCRIPTION\n  --json is unavailable' },
    { listHelp: 'FLAGS\n  --project string    Use --json for output.' },
    { listHelp: 'FLAGS\n  --json    Output\n             --project string' },
  ]) {
    peer.probe = () => ({ ...profile, ...delta })
    assert.throws(() => new ThreadReader(peer))
  }
})

test('duplicate thread IDs with conflicting metadata block reconciliation before detail lookup', (t) => {
  const f = fixture(t)
  const peer = new FixturePeer(f.peers)
  const run = f.open().start(input, 'running')
  const [row] = peer.list(run)
  assert.ok(row)
  let reads = 0
  const show = peer.show.bind(peer)
  peer.show = (id, active) => {
    reads++
    return show(id, active)
  }
  const reader = new ThreadReader(peer)
  for (const delta of [{ title: 'other' }, { projectId: 'lumen-demo' }]) {
    peer.list = () => [row, { ...row, ...delta, latestRunId: 'different-run' }]
    assert.deepEqual(reader.inspect(run), { kind: 'uncertain' })
  }
  const paused = new FixtureService(f.store, peer).refresh(run)
  assert.equal(paused.status, 'paused')
  assert.equal(reads, 0)
})

test('a future schema preserves the original journal mode and database bytes', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'forgecrade-future-'))
  t.after(() => rmSync(dir, { recursive: true }))
  const path = join(dir, 'future.sqlite')
  const db = new DatabaseSync(path)
  db.exec('PRAGMA journal_mode=DELETE; PRAGMA user_version=999')
  db.close()
  const original = readFileSync(path)
  assert.throws(() => new Store(path), /Unsupported schema/)
  assert.deepEqual(readFileSync(path), original)
  const reopened = new DatabaseSync(path, { readOnly: true })
  try {
    assert.equal(reopened.prepare('PRAGMA journal_mode').get()?.journal_mode, 'delete')
  } finally {
    reopened.close()
  }
})

test('binding IDs accept provider identifiers but reject punctuation-only or whitespace values', () => {
  const valid = {
    threadId: 'mcp:4cd71d69-09d2-47a6-ae62-a49587ba0335',
    runtimeRunId: 'mcp:thread:mcp%3A4cd71d69-09d2-47a6-ae62-a49587ba0335:attempt:1',
  }
  assert.deepEqual(Binding.parse(valid), valid)
  for (const field of [
    { threadId: 'mcp:' + '-'.repeat(36) },
    { threadId: 'mcp:' + '0'.repeat(36) },
    { runtimeRunId: '   ' },
    { runtimeRunId: '---' },
    { runtimeRunId: 'run:%3' },
    { runtimeRunId: 'run:two words' },
  ]) {
    assert.throws(() => Binding.parse({ ...valid, ...field }))
  }
})

test('audit checks chronology and actors, allowing gaps in the global sequence across projects', (t) => {
  const f = fixture(t)
  const run = f.store.request(input)
  f.store.request({ ...input, projectId: 'lumen-demo' })
  const claimed = f.store.claim(run)
  assert.ok(claimed)
  const snapshot = f.store.project(project)
  assert.deepEqual(
    snapshot.events.map((e) => e.sequence),
    [3, 1],
  )
  for (const [index, patch] of [
    [0, { kind: 'requested' }],
    [0, { kind: 'observed' }],
    [0, { actor: 'local-reviewer' }],
    [0, { approvalId: '12345678-0000-4000-8000-0123456789ab' }],
    [1, { kind: 'approved' }],
    [1, { status: 'running' }],
    [1, { sequence: 3 }],
    [1, { kind: 'dispatched', status: 'running' }],
  ] as const) {
    const events = snapshot.events.map((event, i) => (i === index ? { ...event, ...patch } : event))
    assert.throws(() => Projection.parse({ ...snapshot, events }))
  }
  const withBinding = {
    ...claimed,
    binding: { threadId: 'mcp:4cd71d69-09d2-47a6-ae62-a49587ba0335', runtimeRunId: 'run-1' },
  }
  assert.throws(() => Projection.parse({ ...snapshot, runs: [withBinding] }))
})

test('approval audit must match the pending request, actor, decision and terminal status', (t) => {
  const f = fixture(t)
  const result = f.open().start(input)
  const { approval } = result
  assert.ok(approval)
  const pending = f.store.project(project)
  assert.throws(() =>
    Projection.parse({
      ...pending,
      runs: [{ ...result, approval: { ...approval, expiresAt: approval.expiresAt + 1 } }],
    }),
  )
  const another = '12345678-0000-4000-8000-0123456789ab'
  for (const id of [null, another]) {
    assert.throws(() =>
      Projection.parse({
        ...pending,
        events: pending.events.map((e, i) => (i === 0 ? { ...e, approvalId: id } : e)),
      }),
    )
  }
  f.store.decide(choice(result))
  const final = f.store.project(project)
  for (const patch of [
    { approvalId: null },
    { approvalId: another },
    { kind: 'observed' },
    { kind: 'rejected' },
    { actor: 'fixture' },
    { at: 999 },
    { at: approval.expiresAt },
  ]) {
    const events = final.events.map((e, i) => (i === 0 ? { ...e, ...patch } : e))
    assert.throws(() => Projection.parse({ ...final, events }))
  }
  for (const patch of [
    { kind: 'observed', status: 'failed', approvalId: null },
    { kind: 'uncertain', status: 'paused', approvalId: null },
  ]) {
    const events = final.events.map((e, i) => (i === 1 ? { ...e, ...patch } : e))
    assert.throws(() => Projection.parse({ ...final, events }))
  }
  assert.deepEqual(Projection.parse(final), final)
})

test('decision checks the stored deadline against the audit inside the write transaction', (t) => {
  const f = fixture(t)
  const run = f.open().start(input)
  assert.ok(run.approval)
  f.advance(run.approval.expiresAt)
  const db = new DatabaseSync(f.path)
  try {
    db.exec(
      "UPDATE runs SET body=json_set(body,'$.approval.expiresAt',json_extract(body,'$.approval.expiresAt')+1)",
    )
    assert.throws(() => f.store.decide(choice(run)))
    assert.equal(db.prepare('SELECT count(*) AS n FROM audit').get()?.n, 3)
    assert.equal(db.prepare('SELECT count(*) AS n FROM operations').get()?.n, 1)
  } finally {
    db.close()
  }
})
