import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { randomUUID } from 'node:crypto'
import { existsSync, mkdtempSync, mkdirSync, rmSync, writeFileSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { PlanAudit, PlanOutput, taskScope, type PlanControl } from '@forgecrade/contracts'
import { Conflict, defaultLimits, invoiceGraph, leaseMs, replayPlan } from '@forgecrade/domain'
import {
  withFixtureLock,
  FixturePeer,
  InvoiceRepository,
  ToyPeer,
  ToyRepository,
} from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Planner } from '../plan.js'
import { FixtureService, project, seed } from '../service.js'
import { TaskService } from '../task.js'

function setup(t: TestContext, realTime = false) {
  const root = mkdtempSync(join(tmpdir(), 'forge-durable-'))
  let time = 1000
  const stores: Store[] = []
  t.after(() => {
    for (const store of stores) store.close()
    rmSync(root, { recursive: true })
  })
  const git = new InvoiceRepository(root)
  function open() {
    const store = new Store(join(root, 'state.sqlite'), realTime ? Date.now : () => time)
    stores.push(store)
    const planner = new Planner(store.plans, git)
    return { store, planner }
  }
  const { store, planner } = open()
  const state = () => replayPlan(store.plans.events())
  const command = (action: PlanControl['action']): PlanControl => ({
    action,
    run: state().seed.run,
    actor: 'local-reviewer',
    key: randomUUID(),
  })
  return {
    root,
    store,
    planner,
    git,
    open,
    command,
    state,
    advance: (ms: number) => {
      time += ms
    },
  }
}

for (const point of ['seed', 'before', 'worker-result', 'partial', 'complete', 'reviewed']) {
  const recoverable = point === 'complete' || point === 'reviewed'
  const written = recoverable || point === 'partial'
  test('SIGKILL and restart at checkpoint ' + point, async (t) => {
    const f = setup(t, true)
    const child = spawnSync(
      process.execPath,
      [fileURLToPath(new URL('./kill-plan.js', import.meta.url)), f.root, point],
      {
        env: { PATH: '/usr/bin:/bin' },
        stdio: 'ignore',
        timeout: 20000,
      },
    )
    assert.equal(child.signal, 'SIGKILL')
    if (point === 'seed') {
      assert.deepEqual(f.store.plans.events(), [])
      assert.equal(existsSync(f.git.toy.repo), false)
      assert.equal((await f.open().planner.run()).status, 'awaiting_approval')
      return
    }
    assert.equal(f.state().status, point === 'reviewed' ? 'running' : 'reserved')
    if (point !== 'reviewed') assert.equal(f.state().lease?.pid, child.pid)
    assert.ok(!JSON.stringify(PlanAudit.parse(f.store.plans.events())).includes('"pid"'))
    assert.ok(!JSON.stringify(PlanOutput.parse(f.state())).includes('"pid"'))
    const file = join(f.root, 'net-1', 'net.txt')
    if (!written) assert.equal(existsSync(file), false)
    else assert.equal(readFileSync(file, 'utf8'), '100\n')
    const compute = f.git.compute.bind(f.git)
    const launched: string[] = []
    f.git.compute = async (plan, job, signal) => {
      launched.push(job.task + '-' + job.attempt)
      return compute(plan, job, signal)
    }
    if (point === 'before') {
      const holder = withFixtureLock(f.root, (fd) =>
        spawn(process.execPath, ['-e', 'process.stdin.resume()'], {
          env: {},
          stdio: ['pipe', 'ignore', 'ignore', fd],
        }),
      )
      const exited = once(holder, 'exit')
      try {
        await assert.rejects(f.open().planner.run(), /Unverified synthetic checkout/)
        assert.ok(f.state().lease)
      } finally {
        holder.stdin?.end()
        await exited
      }
    }
    const plan = await f.open().planner.run()
    assert.equal(plan.lease, undefined)
    assert.equal(plan.status, !recoverable ? 'reserved' : 'awaiting_approval')
    assert.deepEqual(launched, !recoverable ? [] : ['tax-2', 'summary-1', 'total-1'])
    assert.equal(
      f.store.plans.events().filter((e) => e.kind === 'stopped').length,
      point === 'reviewed' ? 0 : 1,
    )
    assert.deepEqual(await f.open().planner.run(), plan)
    assert.equal(f.git.target(), undefined)
    if (!written) assert.equal(existsSync(file), false)
    else assert.equal(readFileSync(file, 'utf8'), '100\n')
    if (!recoverable) {
      assert.equal(plan.hold, 'interrupted')
      assert.equal(f.planner.control(f.command('cancel')).status, 'cancelled')
    }
  })
}

test('pause drains the claimed wave, resume and deduplication survive restart', async (t) => {
  const f = setup(t)
  const other = f.open()
  const pending = f.planner.run()
  const pause = f.command('pause')
  assert.throws(() => other.planner.control({ ...pause, run: randomUUID() }), Conflict)
  assert.throws(() => other.planner.control({ ...pause, actor: 'other' }))
  assert.throws(() => other.planner.control({ ...pause, extra: true }))
  other.planner.control(pause)
  assert.throws(() => other.planner.control({ ...pause, action: 'resume' }), Conflict)
  const plan = await pending
  assert.equal(plan.paused, true)
  assert.equal(plan.turns, 2)
  assert.equal(plan.reviews.length, 2)
  assert.deepEqual(await f.open().planner.run(), plan)
  other.planner.control(f.command('resume'))
  assert.equal(f.planner.control(pause).paused, false)
  const done = await f.planner.run()
  assert.equal(done.turns, 5)
  assert.equal(done.status, 'awaiting_approval')
  const decision = { gate: done.gate, choice: 'approve' }
  other.planner.control(f.command('pause'))
  assert.throws(() => f.planner.decide(decision), Conflict)
  const cancel = f.command('cancel')
  assert.equal(other.planner.control(cancel).status, 'cancelled')
  assert.deepEqual(f.planner.control(cancel), await f.open().planner.run())
  assert.throws(() => f.planner.decide(decision), Conflict)
  assert.equal(f.git.target(), undefined)
})

test(
  'heartbeat renews a live owner, cancellation waits for both interrupts and fences late values',
  { timeout: 15000 },
  async (t) => {
    const f = setup(t)
    const other = f.open()
    let release!: () => void
    const released = new Promise<void>((resolve) => {
      release = resolve
    })
    let interrupted = 0
    f.git.compute = async (_plan, _job, signal) => {
      assert.ok(signal)
      await new Promise<void>((resolve) =>
        signal.addEventListener(
          'abort',
          () => {
            interrupted++
            resolve()
          },
          { once: true },
        ),
      )
      await released
      return '100\n'
    }
    const pending = f.planner.run()
    const initial = f.state().lease
    assert.ok(initial)
    f.advance(leaseMs / 2 + 1)
    try {
      for (let i = 0; i < 100 && f.state().lease?.expiresAt === initial.expiresAt; i++)
        await delay(20)
      const current = f.state().lease
      assert.ok(current && current.expiresAt > initial.expiresAt && current.token === initial.token)
      f.advance(leaseMs / 2)
      assert.deepEqual((await other.planner.run()).lease, current)
      const cancel = f.command('cancel')
      assert.equal(other.planner.control(cancel).status, 'cancelling')
      for (let i = 0; i < 100 && interrupted < 2; i++) await delay(20)
      assert.equal(interrupted, 2)
      assert.equal((await other.planner.run()).status, 'cancelling')
    } finally {
      release()
    }
    const plan = await pending
    assert.equal(plan.status, 'cancelled')
    assert.equal(plan.lease, undefined)
    assert.equal(existsSync(join(f.root, 'net-1', 'net.txt')), false)
    assert.deepEqual(await other.planner.run(), plan)
  },
)

test('expired lease never renews or writes even if the owner remains alive', async (t) => {
  const f = setup(t)
  const pending = f.planner.run()
  f.advance(leaseMs)
  const other = f.open()
  assert.ok((await other.planner.run()).lease)
  const plan = await pending
  assert.equal(plan.hold, 'expired')
  assert.equal(plan.lease, undefined)
  assert.equal(plan.turns, 2)
  assert.equal(existsSync(join(f.root, 'net-1', 'net.txt')), false)
  assert.deepEqual(await other.planner.run(), plan)
  assert.throws(
    () =>
      replayPlan([...f.store.plans.events(), { kind: 'heartbeat', at: 1000 + leaseMs, token: 2 }]),
    Conflict,
  )
})

test('invalid budgets have zero effects, one worker and two turns persist across restarts', async (t) => {
  const f = setup(t)
  for (const patch of [
    { turns: 9 },
    { turns: 0 },
    { concurrency: 3 },
    { concurrency: '1' },
    { durationMs: 0 },
    { durationMs: 0.5 },
    { extra: 1 },
  ]) {
    await assert.rejects(f.planner.run('standard', { ...defaultLimits, ...patch }))
  }
  assert.equal(existsSync(f.git.toy.repo), false)
  assert.deepEqual(f.store.plans.events(), [])
  const plan = await f.planner.run('standard', { ...defaultLimits, concurrency: 1, turns: 2 })
  assert.equal(plan.limit, 'turns')
  assert.equal(plan.turns, 2)
  assert.equal(plan.status, 'budget_exhausted')
  assert.equal(plan.gate, undefined)
  assert.deepEqual(
    f.store.plans
      .events()
      .filter((e) => e.kind === 'reserved')
      .map((e) => e.jobs.length),
    [1, 1],
  )
  assert.deepEqual(await f.open().planner.run(), plan)
  await assert.rejects(f.planner.run('standard', defaultLimits), Conflict)
})

test('duration expires during compute before any result is written', async (t) => {
  const f = setup(t)
  const pending = f.planner.run('standard', { ...defaultLimits, durationMs: 100 })
  f.advance(100)
  const plan = await pending
  assert.equal(plan.status, 'budget_exhausted')
  assert.equal(plan.limit, 'duration')
  assert.equal(existsSync(join(f.root, 'net-1', 'net.txt')), false)
  assert.deepEqual(await f.open().planner.run(), plan)
})

test('WAL backup restores all three journals at one checkpoint and rejects a damaged copy', async (t) => {
  const f = setup(t)
  seed(new FixtureService(f.store, new FixturePeer(join(f.root, 'peer'))))
  const root = join(f.root, 'toy')
  mkdirSync(root)
  const toy = new ToyRepository(root)
  const service = new TaskService(f.store.journal, toy, new ToyPeer(toy))
  const registration = service.command({ ...taskScope, op: 'register', key: 'register-toy' })
    .events[0]
  assert.ok(registration?.status === 'registered')
  service.command({ ...taskScope, op: 'start', key: 'start-toy', baseSha: registration.baseSha })
  service.recover()
  const plan = await f.planner.run()
  const backup = f.store.backup()
  t.after(backup.dispose)
  f.open().planner.control(f.command('cancel'))
  const copy = backup.restore()
  assert.equal(copy.version, f.store.version)
  assert.equal(copy.plan?.run, plan.seed.run)
  assert.equal(copy.plan?.status, 'awaiting_approval')
  assert.equal(copy.task, 'awaiting_approval')
  assert.deepEqual(
    copy.runs,
    f.store.project(project).runs.map((r) => ({ project, run: r.runId, status: r.status })),
  )
  assert.deepEqual(
    copy.runs.map((r) => r.status),
    ['awaiting_approval', 'paused', 'failed'],
  )
  assert.deepEqual(backup.restore(), copy)
  writeFileSync(backup.file, 'incomplete')
  assert.throws(() => backup.restore(), /checksum/)
  assert.equal(f.state().status, 'cancelled')
})

test('expiry at the repository boundary blocks a late first write', async (t) => {
  const f = setup(t)
  const commit = f.git.commit.bind(f.git)
  f.git.commit = (...args) => {
    f.advance(leaseMs)
    commit(...args)
  }
  const plan = await f.planner.run()
  assert.equal(plan.hold, 'expired')
  assert.equal(existsSync(join(f.root, 'net-1', 'net.txt')), false)
  assert.equal(plan.gate, undefined)
})

test('old journals replay and new reservations receive distinct fencing tokens', async (t) => {
  const f = setup(t)
  const plan = await f.planner.run()
  const events = f.store.plans.events()
  const tokens = events.filter((e) => e.kind === 'reserved').map((e) => e.lease?.token)
  assert.equal(new Set(tokens).size, 3)
  assert.ok(tokens.every((token) => token !== undefined))
  const firstWave = events.slice(0, 3)
  const review = firstWave[2]
  assert.ok(review?.kind === 'reviewed')
  assert.throws(
    () => replayPlan([...firstWave.slice(0, 2), { ...review, at: review.at + leaseMs }]),
    Conflict,
  )
  const legacy = events.filter((e) => e.kind !== 'heartbeat')
  for (const event of legacy) {
    if (event.kind === 'planned') delete event.limits
    if (event.kind === 'reserved') delete event.lease
  }
  assert.deepEqual(replayPlan(legacy).gate, plan.gate)
})

test('an unfinished M3 plan does not inherit a retroactive deadline', async (t) => {
  const f = setup(t)
  f.store.plans.change((_, now) => ({
    kind: 'planned',
    at: now(),
    graph: invoiceGraph,
    run: randomUUID(),
    scenario: 'standard',
    baseSha: f.git.provision(),
  }))
  f.advance(defaultLimits.durationMs + 1)
  assert.equal((await f.planner.run()).status, 'awaiting_approval')
})

test('an expired owner cannot invalidate a reservation after a delayed verification', async (t) => {
  const f = setup(t)
  const verify = f.git.verify.bind(f.git)
  f.git.verify = (plan) => {
    if (plan.lease) {
      f.advance(leaseMs)
      throw new Error('Unconfirmed')
    }
    verify(plan)
  }
  const plan = await f.planner.run()
  assert.equal(plan.hold, 'expired')
  const history = f.store.plans.events().slice(0, 2)
  assert.throws(
    () => replayPlan([...history, { kind: 'invalidated', at: 1000 + leaseMs }]),
    Conflict,
  )
})

test('interruption before acquiring a Git lock prevents the callback', (t) => {
  const f = setup(t)
  const signal = AbortSignal.abort()
  assert.throws(() => withFixtureLock(f.root, () => assert.fail('unexpected callback'), signal), {
    name: 'AbortError',
  })
})
