import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { execFileSync, spawnSync } from 'node:child_process'
import {
  lstatSync,
  readdirSync,
  chmodSync,
  mkdtempSync,
  renameSync,
  statSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { approvalLifetimeMs, destination, type Job } from '@forgecrade/contracts'
import {
  Conflict,
  council,
  invoiceGraph,
  replayPlan,
  validateGraph,
  type Plan,
} from '@forgecrade/domain'
import { InvoiceRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Planner } from '../plan.js'

function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'forge-plan-'))
  let time = 10000
  const stores: Store[] = []
  t.after(() => {
    for (const store of stores) store.close()
    rmSync(root, { recursive: true })
  })
  const git = new InvoiceRepository(root)
  function open() {
    const store = new Store(join(root, 'state.sqlite'), () => time)
    stores.push(store)
    const planner = new Planner(store.plans, git)
    return { planner, journal: store.plans }
  }
  function cmd(...args: string[]) {
    return execFileSync('git', args, {
      cwd: git.toy.repo,
      stdio: ['ignore', 'pipe', 'pipe'],
      encoding: 'utf8',
      env: { PATH: '/usr/bin:/bin', GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' },
    }).trim()
  }
  function inventory() {
    // All original fixture files (including loose/packed objects, refs, reflogs,
    // indexes and worktrees). The SQLite journal is outside these directories.
    const files = readdirSync(root, { withFileTypes: true })
      .filter((entry) => entry.isDirectory())
      .flatMap((entry) =>
        readdirSync(join(root, entry.name), { recursive: true, encoding: 'utf8' }).map((file) =>
          join(entry.name, file),
        ),
      )
      .sort()
      .flatMap((file) => {
        const info = lstatSync(join(root, file), { bigint: true })
        if (!info.isFile()) return []
        const { dev, ino, nlink, size, mtimeNs, ctimeNs } = info
        return [{ file, dev, ino, nlink, size, mtimeNs, ctimeNs }]
      })
    return {
      files,
      objects: cmd(
        'cat-file',
        '--batch-all-objects',
        '--batch-check=%(objectname) %(objecttype) %(objectsize)',
      ),
      refs: cmd('for-each-ref', '--format=%(refname) %(objectname) %(symref)'),
      worktrees: cmd('worktree', 'list', '--porcelain'),
    }
  }
  return {
    ...open(),
    inventory,
    root,
    git,
    open,
    cmd,
    expire: () => {
      time += approvalLifetimeMs
    },
  }
}
function interruptDecision(
  root: string,
  decision: ReturnType<typeof approve>,
  point: 'before-ref' | 'after-ref',
) {
  const child = spawnSync(
    process.execPath,
    [fileURLToPath(new URL('./kill-plan.js', import.meta.url)), root, point],
    {
      env: { PATH: '/usr/bin:/bin' },
      input: JSON.stringify(decision),
      timeout: 20000,
    },
  )
  assert.equal(child.signal, 'SIGKILL')
}
function approve(plan: Plan) {
  assert.equal(plan.status, 'awaiting_approval')
  assert.ok(plan.gate)
  return { gate: plan.gate, choice: 'approve' as const }
}

test('DAG rejects missing, duplicate, cyclic, unsafe or unbounded work', () => {
  const net = { id: 'net', needs: [] }
  const tax = { id: 'tax', needs: ['net'] }
  assert.deepEqual(validateGraph({ limit: 1, nodes: [tax, net] }).nodes, [net, tax])
  for (const nodes of [
    [],
    [net, net],
    [tax],
    [{ ...net, needs: ['net'] }],
    [net, { ...tax, needs: ['net', 'net'] }],
    [tax, { ...net, needs: ['tax'] }],
    [{ ...net, id: '../net' }],
    [{ ...net, command: 'other' }],
  ]) {
    assert.throws(() => validateGraph({ limit: 2, nodes }))
  }
  for (const limit of [0, 3, 1.5, '1'])
    assert.throws(() => validateGraph({ ...invoiceGraph, limit }))
})

test('two schedulers share a reservation, bounded parallel workers pin reviewed parents and integrate once', async (t) => {
  const f = fixture(t)
  const other = f.open()
  const compute = f.git.compute.bind(f.git)
  let active = 0,
    peak = 0
  const jobs = new Set<string>()
  f.git.compute = async (plan, job) => {
    const key = job.task + '-' + job.attempt
    assert.ok(!jobs.has(key))
    jobs.add(key)
    peak = Math.max(peak, ++active)
    try {
      return await compute(plan, job)
    } finally {
      active--
    }
  }
  const first = f.planner.run()
  const second = await other.planner.run()
  assert.equal(second.status, 'reserved')
  assert.equal(jobs.size, 2)
  const plan = await first
  assert.equal(peak, 2)
  assert.equal(jobs.size, 5)
  assert.equal(f.git.target(), undefined)
  const decision = approve(plan)
  assert.deepEqual((await other.planner.run()).gate, decision.gate)
  assert.equal(f.cmd('worktree', 'list', '--porcelain').split('worktree ').length - 1, 6)
  const [net, bad, tax, summary, total] = plan.reviews
  assert.ok(net && bad && tax && summary && total)
  assert.equal(bad.scope.pass, true)
  assert.equal(bad.arithmetic.pass, false)
  assert.equal(council(bad), false)
  assert.throws(() => council({ ...tax, scope: bad.scope }), Conflict)
  assert.equal(tax.attempt, 2)
  assert.deepEqual(tax.parents, [bad.sha])
  assert.deepEqual(summary.parents, [net.sha])
  assert.deepEqual(total.parents, [net.sha, tax.sha])
  assert.equal(f.cmd('show', '-s', '--format=%P', total.sha + '^'), net.sha + ' ' + tax.sha)
  assert.equal(f.cmd('show', bad.sha + ':tax.txt'), '21')
  assert.equal(f.cmd('show', total.sha + ':tax.txt'), '22')
  const result = other.planner.decide(decision)
  assert.equal(result.status, 'integrated')
  assert.equal(result.integratedSha, f.git.target())
  assert.equal(f.cmd('show', destination + ':total.txt'), '122')
  assert.equal(f.cmd('show', destination + ':summary.txt'), '200')
  assert.equal(f.git.toy.original(), plan.seed.baseSha)
  assert.deepEqual(f.planner.decide(decision), result)
  assert.throws(() => f.planner.decide({ ...decision, choice: 'reject' }), Conflict)
  assert.equal(f.journal.events().filter((e) => e.kind === 'decided').length, 1)
  assert.equal(f.journal.events().filter((e) => e.kind === 'integrated').length, 1)
})

test('conflicting leaves survive integration unchanged with no destination or merge in progress', async (t) => {
  const f = fixture(t)
  const plan = await f.planner.run('conflict')
  const decision = approve(plan)
  const state = f.planner.decide(decision)
  assert.equal(state.status, 'conflict')
  assert.equal(f.git.target(), undefined)
  assert.equal(f.git.toy.original(), plan.seed.baseSha)
  f.git.verify(plan)
  for (const [name, value] of [
    ['total-1', '122'],
    ['summary-1', '200'],
  ] as const) {
    assert.equal(readFileSync(join(f.root, name, 'total.txt'), 'utf8'), value + '\n')
  }
  assert.deepEqual(await f.open().planner.run('conflict'), state)
  await assert.rejects(f.planner.run('standard'), Conflict)
})

test('failed second council stops dependent and gate, including after restart', async (t) => {
  const f = fixture(t)
  const plan = await f.planner.run('exhausted')
  assert.equal(plan.status, 'exhausted')
  assert.equal(plan.reviews.filter((r) => r.task === 'tax').length, 2)
  assert.ok(!plan.reviews.some((r) => r.task === 'total'))
  assert.equal(plan.gate, undefined)
  assert.equal(f.git.target(), undefined)
  assert.deepEqual(await f.open().planner.run('exhausted'), plan)
})

test('wrong scope, command, SHA, attempt, expiry or identity never authorizes integration', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  const { gate } = decision
  const sha = '0'.repeat(40)
  for (const patch of [
    { id: crypto.randomUUID() },
    { run: crypto.randomUUID() },
    { risk: 'other' },
    { project: 'other' },
    { actor: 'other' },
    { action: 'other' },
    { destination: 'refs/heads/main' },
    { commandHash: '0'.repeat(64) },
    { baseSha: sha },
    { expiresAt: gate.expiresAt + 1 },
    { extra: true },
    { sources: gate.sources.map((s) => ({ ...s, sha })) },
    { sources: gate.sources.map((s) => ({ ...s, attempt: 1 })) },
  ]) {
    assert.throws(() => f.planner.decide({ ...decision, gate: { ...gate, ...patch } }))
  }
  assert.equal(f.git.target(), undefined)
  assert.equal(f.journal.events().at(-1)?.kind, 'requested')
  f.expire()
  assert.equal(f.planner.decide(decision).status, 'invalidated')
  assert.equal(f.git.target(), undefined)
})

test('changed predecessor invalidates the gate even after the working copy is restored', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  const path = join(f.root, 'net-1', 'net.txt')
  writeFileSync(path, '101\n')
  assert.equal(f.planner.decide(decision).status, 'invalidated')
  assert.equal(readFileSync(path, 'utf8'), '101\n')
  writeFileSync(path, '100\n')
  assert.throws(() => f.open().planner.decide(decision), Conflict)
  assert.equal(f.git.target(), undefined)
})

test('destination moved before decision is preserved', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  f.cmd('update-ref', destination, decision.gate.baseSha)
  assert.equal(f.planner.decide(decision).status, 'invalidated')
  assert.equal(f.git.target(), decision.gate.baseSha)
})

test('uncertain partial wave never resends, forks or starts dependents', async (t) => {
  const f = fixture(t)
  const compute = f.git.compute.bind(f.git)
  f.git.compute = async (plan, job) => {
    if (job.task === 'tax') throw new Error('Interrupted')
    return compute(plan, job)
  }
  const plan = await f.planner.run()
  assert.equal(plan.status, 'reserved')
  const before = f.cmd('worktree', 'list', '--porcelain')
  f.git.compute = async () => assert.fail('redispatched')
  assert.deepEqual(await f.open().planner.run(), plan)
  assert.equal(f.cmd('worktree', 'list', '--porcelain'), before)
  assert.deepEqual(
    f.journal.events().map((e) => e.kind),
    ['planned', 'reserved', 'stopped'],
  )
  assert.equal(f.git.target(), undefined)
})

test('lost reviews recovered from exact commits without repeating a worker', async (t) => {
  const f = fixture(t)
  const review = f.git.review.bind(f.git)
  f.git.review = () => {
    throw new Error('Interrupted')
  }
  assert.equal((await f.planner.run()).status, 'reserved')
  const before = f.cmd('worktree', 'list', '--porcelain')
  f.git.review = review
  const plan = await f.open().planner.run()
  approve(plan)
  const after = f.cmd('worktree', 'list', '--porcelain').split('\n\n')
  for (const tree of before.split('\n\n')) assert.ok(after.includes(tree))
  assert.equal(after.length, 6)
  const events = f.journal.events()
  const wave = events.find((e) => e.kind === 'reserved')
  assert.ok(wave)
  const job: Job | undefined = wave.jobs[0]
  assert.ok(job)
  job.parents = ['0'.repeat(40)]
  assert.throws(() => replayPlan(events), Conflict)
})

test('lost confirmation after ref creation reconciles without writing twice', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  interruptDecision(f.root, decision, 'after-ref')
  const integrate = t.mock.method(f.git, 'integrate')
  const published = f.git.target()
  assert.ok(published)
  const ref = join(f.git.toy.repo, '.git', destination)
  const before = statSync(ref, { bigint: true })
  const file = join(f.root, 'net-1', 'net.txt')
  writeFileSync(file, 'edited after publication\n')
  assert.equal(f.journal.events().at(-1)?.kind, 'decided')
  f.expire()
  const original = f.inventory()
  const compute = t.mock.method(f.git, 'compute')
  const result = await f.open().planner.run()
  assert.equal(result.status, 'integrated')
  assert.equal(result.integratedSha, published)
  assert.equal(f.git.target(), published)
  const after = statSync(ref, { bigint: true })
  assert.deepEqual([after.ino, after.ctimeNs], [before.ino, before.ctimeNs])
  assert.equal(readFileSync(file, 'utf8'), 'edited after publication\n')
  assert.equal(f.journal.events().filter((e) => e.kind === 'integrated').length, 1)
  assert.deepEqual(f.planner.decide(decision), result)
  assert.deepEqual(
    integrate.mock.calls.map((call) => call.arguments[2]),
    [false],
  )
  assert.equal(compute.mock.callCount(), 0)
  assert.deepEqual(f.inventory(), original)
})

for (const [kind, suffix] of [
  ['commit', ''],
  ['tree', '^{tree}'],
  ['blob', ':total.txt'],
] as const) {
  test('published snapshot stays pending until Git can read its ' + kind, async (t) => {
    const f = fixture(t)
    const decision = approve(await f.planner.run())
    interruptDecision(f.root, decision, 'after-ref')
    const published = f.git.target()
    assert.ok(published)
    const id = f.cmd('rev-parse', published + suffix)
    assert.equal(f.cmd('cat-file', '-t', id), kind)
    const object = join(f.git.toy.repo, '.git', 'objects', id.slice(0, 2), id.slice(2))
    const saved = join(f.root, 'saved-object')
    const events = f.journal.events()
    assert.equal(events.at(-1)?.kind, 'decided')
    const compute = t.mock.method(f.git, 'compute')
    f.expire()
    renameSync(object, saved)
    try {
      const missing = f.inventory()
      assert.equal(f.git.target(), published)
      const pending = await f.open().planner.run()
      assert.equal(pending.status, 'approved')
      assert.deepEqual(pending.decision, decision)
      assert.deepEqual(f.planner.decide(decision), pending)
      assert.deepEqual(f.journal.events(), events)
      assert.deepEqual(f.inventory(), missing)
    } finally {
      renameSync(saved, object)
    }
    const restored = f.inventory()
    const result = await f.open().planner.run()
    assert.equal(result.status, 'integrated')
    assert.equal(result.integratedSha, published)
    assert.deepEqual(f.planner.decide(decision), result)
    assert.deepEqual(await f.open().planner.run(), result)
    assert.deepEqual(
      f.journal
        .events()
        .slice(events.length)
        .map((e) => e.kind),
      ['integrated'],
    )
    assert.equal(compute.mock.callCount(), 0)
    assert.deepEqual(f.inventory(), restored)
  })
}

for (const [condition, expected] of [
  ['intact', 'approved'],
  ['drift', 'invalidated'],
  ['conflict', 'conflict'],
] as const) {
  test('recovery without a reference after interruption: ' + condition, async (t) => {
    const f = fixture(t)
    const scenario = condition === 'conflict' ? 'conflict' : 'standard'
    const decision = approve(await f.planner.run(scenario))
    const before = f.inventory()
    interruptDecision(f.root, decision, 'before-ref')
    assert.deepEqual(f.inventory(), before)
    const integrate = t.mock.method(f.git, 'integrate')
    assert.equal(f.journal.events().at(-1)?.kind, 'decided')
    assert.equal(f.git.target(), undefined)
    if (condition === 'drift') writeFileSync(join(f.root, 'net-1', 'net.txt'), 'changed\n')
    const original = f.inventory()
    const compute = t.mock.method(f.git, 'compute')
    const recovered = await f.open().planner.run(scenario)
    assert.equal(recovered.status, expected)
    assert.deepEqual(f.planner.decide(decision), recovered)
    assert.deepEqual(
      integrate.mock.calls.map((call) => call.arguments[2]),
      condition === 'intact' ? [false, false] : [false],
    )
    assert.equal(compute.mock.callCount(), 0)
    assert.deepEqual(f.inventory(), original)
    assert.equal(f.git.target(), undefined)
    assert.equal(f.git.toy.original(), decision.gate.baseSha)
    assert.equal(f.journal.events().filter((e) => e.kind === 'decided').length, 1)
  })
}

test('recovery preserves conflict objects created before a lost receipt', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run('conflict'))
  const integrate = f.git.integrate.bind(f.git)
  f.git.integrate = (...args) => {
    assert.equal(integrate(...args), 'conflict')
    throw new Error('Lost conflict result')
  }
  assert.throws(() => f.planner.decide(decision), /Lost conflict result/)
  f.git.integrate = integrate
  const original = f.inventory()
  const compute = t.mock.method(f.git, 'compute')
  const recovered = await f.open().planner.run('conflict')
  assert.equal(recovered.status, 'conflict')
  assert.equal(f.git.target(), undefined)
  assert.equal(compute.mock.callCount(), 0)
  assert.deepEqual(f.inventory(), original)
})

for (const reachable of [true, false]) {
  test(
    'reconstruction limits apply to approved history only, oversized object reachable = ' +
      reachable,
    async (t) => {
      const f = fixture(t)
      f.git.provision()
      const amend = (message: string) =>
        f.cmd(
          '-c',
          'user.name=Fixture',
          '-c',
          'user.email=fixture@example.invalid',
          'commit',
          '--amend',
          '-qm',
          message,
        )
      amend('x'.repeat(4097))
      if (!reachable) amend('seed')
      const decision = approve(await f.planner.run())
      interruptDecision(f.root, decision, 'after-ref')
      // Also cover a local pack and an unrelated object retained in the reflog.
      f.cmd('repack', '-a')
      const original = f.inventory()
      const compute = t.mock.method(f.git, 'compute')
      const recovery = f.open().planner.run()
      if (reachable) {
        await assert.rejects(recovery, /Unverified synthetic checkout/)
        assert.equal(f.journal.events().at(-1)?.kind, 'decided')
      } else {
        const result = await recovery
        assert.equal(result.status, 'integrated')
        assert.equal(result.integratedSha, f.git.target())
      }
      assert.equal(compute.mock.callCount(), 0)
      assert.deepEqual(f.inventory(), original)
      assert.equal(
        readdirSync(f.root).some((entry) => entry.startsWith('.reconcile-')),
        false,
      )
    },
  )
}

test('rejection is final across connections and cannot be changed to approval', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  const other = f.open()
  const reject = { ...decision, choice: 'reject' }
  const rejected = other.planner.decide(reject)
  assert.equal(rejected.status, 'rejected')
  assert.deepEqual(f.planner.decide(reject), rejected)
  assert.throws(() => f.planner.decide(decision), Conflict)
  assert.equal(f.git.target(), undefined)
})

test('same files at a different predecessor commit do not satisfy the gate', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  const worktree = join(f.root, 'net-1')
  const before = f.cmd('-C', worktree, 'rev-parse', 'HEAD')
  f.cmd(
    '-C',
    worktree,
    '-c',
    'user.name=Fixture',
    '-c',
    'user.email=fixture@example.invalid',
    'commit',
    '--allow-empty',
    '-qm',
    'changed revision',
  )
  assert.notEqual(f.cmd('-C', worktree, 'rev-parse', 'HEAD'), before)
  assert.equal(f.cmd('-C', worktree, 'diff', before, 'HEAD'), '')
  assert.equal(f.planner.decide(decision).status, 'invalidated')
  assert.equal(f.git.target(), undefined)
})

test('expiry between durable approval and execution prevents ref creation', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  const integrate = f.git.integrate.bind(f.git)
  f.git.integrate = (...args) => {
    f.expire()
    return integrate(...args)
  }
  const original = f.inventory()
  assert.equal(f.planner.decide(decision).status, 'invalidated')
  assert.equal(f.git.target(), undefined)
  assert.deepEqual(f.inventory(), original)
  assert.deepEqual(
    f.journal
      .events()
      .slice(-2)
      .map((e) => e.kind),
    ['decided', 'invalidated'],
  )
})

test('predecessor drift while a wave computes fences the late results', async (t) => {
  const f = fixture(t)
  const compute = f.git.compute.bind(f.git)
  const written: string[] = []
  const commit = f.git.commit.bind(f.git)
  f.git.compute = async (plan, job) => {
    const value = await compute(plan, job)
    if (job.task === 'summary') writeFileSync(join(f.root, 'net-1', 'net.txt'), 'changed\n')
    return value
  }
  f.git.commit = (plan, job, value) => {
    written.push(job.task)
    commit(plan, job, value)
  }
  const plan = await f.planner.run()
  assert.equal(plan.status, 'invalidated')
  assert.deepEqual(written, ['net', 'tax'])
  assert.equal(f.git.target(), undefined)
})

test('a correct value cannot override a scope veto on the same commit', async (t) => {
  const f = fixture(t)
  const commit = f.git.commit.bind(f.git)
  f.git.commit = (plan, job, value) => {
    commit(plan, job, value)
    if (job.task !== 'net') return
    const tree = join(f.root, 'net-1')
    writeFileSync(join(tree, 'unexpected.txt'), 'extra\n')
    f.cmd('-C', tree, 'add', 'unexpected.txt')
    f.cmd(
      '-C',
      tree,
      '-c',
      'user.name=Fixture',
      '-c',
      'user.email=fixture@example.invalid',
      'commit',
      '--amend',
      '--no-edit',
      '-q',
    )
  }
  const plan = await f.planner.run()
  assert.equal(plan.status, 'invalidated')
  assert.equal(plan.reviews[0]?.arithmetic.pass, true)
  assert.equal(plan.reviews[0]?.scope.pass, false)
  assert.equal(plan.gate, undefined)
  assert.equal(f.git.target(), undefined)
})

test('a corrected total keeps its transitive inputs and integrates only the two DAG leaves', async (t) => {
  const f = fixture(t)
  const compute = f.git.compute.bind(f.git)
  f.git.compute = async (plan, job) =>
    job.task === 'total' && job.attempt === 1 ? '121\n' : compute(plan, job)
  const plan = await f.planner.run()
  const decision = approve(plan)
  const [first, fix] = plan.reviews.filter((r) => r.task === 'total')
  const summary = plan.reviews.find((r) => r.task === 'summary')
  assert.ok(first && fix && summary)
  assert.equal(first.arithmetic.pass, false)
  assert.equal(f.cmd('show', first.sha + ':total.txt'), '121')
  assert.deepEqual(fix.parents, [first.sha])
  assert.equal(decision.gate.sources.find((s) => s.task === 'total')?.sha, fix.sha)
  assert.equal(f.planner.decide(decision).status, 'integrated')
  assert.equal(f.cmd('show', '-s', '--format=%P', destination), fix.sha + ' ' + summary.sha)
  assert.equal(f.cmd('show', destination + ':total.txt'), '122')
  for (const input of first.parents) f.cmd('merge-base', '--is-ancestor', input, destination)
})

test('an unchanged incorrect retry is reviewed exactly once and exhausts the plan', async (t) => {
  const f = fixture(t)
  const compute = f.git.compute.bind(f.git)
  f.git.compute = async (plan, job) => (job.task === 'tax' ? '21\n' : compute(plan, job))
  const plan = await f.planner.run()
  assert.equal(plan.status, 'exhausted')
  const attempts = plan.reviews.filter((r) => r.task === 'tax')
  assert.equal(attempts.length, 2)
  const [first, fix] = attempts
  assert.ok(first && fix)
  assert.deepEqual(fix.parents, [first.sha])
  assert.notEqual(fix.sha, first.sha)
  assert.equal(f.cmd('diff', first.sha, fix.sha), '')
  assert.equal(fix.unchanged, true)
  assert.throws(() => council({ ...fix, arithmetic: { sha: fix.sha, pass: true } }), Conflict)
  assert.equal(fix.scope.pass, true)
  assert.deepEqual(fix.arithmetic, { sha: fix.sha, pass: false })
  assert.equal(plan.pending.length, 0)
  assert.equal(
    plan.reviews.some((r) => r.task === 'total'),
    false,
  )
  assert.equal(
    plan.reviews.some((r) => r.task === 'summary'),
    true,
  )
  assert.equal(plan.gate, undefined)
  f.git.verify(plan)
  assert.deepEqual(await f.open().planner.run(), plan)
})

for (const change of ['renamed', 'executable']) {
  test('a recognized ' + change + ' output records a scope veto', async (t) => {
    const f = fixture(t)
    const commit = f.git.commit.bind(f.git)
    f.git.commit = (plan, job, value) => {
      commit(plan, job, value)
      if (job.task !== 'net') return
      const tree = join(f.root, 'net-1')
      if (change === 'renamed') f.cmd('-C', tree, 'mv', 'net.txt', 'other.txt')
      else {
        chmodSync(join(tree, 'net.txt'), 0o755)
        f.cmd('-C', tree, 'add', '--chmod=+x', 'net.txt')
      }
      f.cmd(
        '-C',
        tree,
        '-c',
        'user.name=Fixture',
        '-c',
        'user.email=fixture@example.invalid',
        'commit',
        '--amend',
        '--no-edit',
        '-q',
      )
    }
    const plan = await f.planner.run()
    assert.equal(plan.status, 'invalidated')
    const vote = plan.reviews.find((r) => r.task === 'net')
    assert.ok(vote)
    assert.deepEqual(vote.scope, { sha: vote.sha, pass: false })
    assert.equal(plan.gate, undefined)
    assert.equal(f.git.target(), undefined)
    assert.deepEqual(await f.open().planner.run(), plan)
  })
}

test('drift after decision and before publication still blocks a new write', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  const integrate = f.git.integrate.bind(f.git)
  f.git.integrate = (...args) => {
    writeFileSync(join(f.root, 'net-1', 'net.txt'), 'changed\n')
    return integrate(...args)
  }
  assert.equal(f.planner.decide(decision).status, 'invalidated')
  assert.equal(f.git.target(), undefined)
})

test('recovery cannot accept a substituted reference after a lost receipt', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  const integrate = f.git.integrate.bind(f.git)
  f.git.integrate = (...args) => {
    integrate(...args)
    throw new Error('Lost result')
  }
  assert.throws(() => f.planner.decide(decision), /Lost result/)
  f.git.integrate = integrate
  const published = f.git.target()
  assert.ok(published)
  f.cmd('update-ref', destination, decision.gate.baseSha, published)
  assert.equal((await f.open().planner.run()).status, 'invalidated')
  assert.equal(f.git.target(), decision.gate.baseSha)
  assert.equal(
    f.journal.events().some((e) => e.kind === 'integrated'),
    false,
  )
})

test('an incomplete wave cannot conceal a confirmed scope violation', async (t) => {
  const f = fixture(t)
  const compute = f.git.compute.bind(f.git)
  f.git.compute = async (plan, job) => {
    if (job.task === 'net') throw new Error('Interrupted')
    return compute(plan, job)
  }
  const commit = f.git.commit.bind(f.git)
  f.git.commit = (plan, job, value) => {
    commit(plan, job, value)
    writeFileSync(join(f.root, 'tax-1', 'unexpected.txt'), 'extra\n')
  }
  const plan = await f.planner.run()
  assert.equal(plan.status, 'invalidated')
  assert.equal(plan.gate, undefined)
  assert.equal(f.git.target(), undefined)
  assert.deepEqual(await f.open().planner.run(), plan)
})

test('renaming an input to the expected output vetoes the attempt before a fix or gate', async (t) => {
  const f = fixture(t)
  const commit = f.git.commit.bind(f.git)
  f.git.commit = (plan, job, value) => {
    commit(plan, job, value)
    if (job.task !== 'summary') return
    const tree = join(f.root, 'summary-1')
    f.cmd('-C', tree, 'mv', '-f', 'net.txt', 'summary.txt')
    f.cmd(
      '-C',
      tree,
      '-c',
      'user.name=Fixture',
      '-c',
      'user.email=fixture@example.invalid',
      'commit',
      '--amend',
      '--no-edit',
      '-q',
    )
  }
  const plan = await f.planner.run()
  const vote = plan.reviews.find((r) => r.task === 'summary')
  assert.ok(vote)
  assert.equal(
    f.cmd('diff', '--find-renames', '--name-status', vote.sha + '^', vote.sha),
    'R100\tnet.txt\tsummary.txt',
  )
  assert.equal(vote.scope.pass, false)
  assert.equal(plan.status, 'invalidated')
  assert.equal(plan.gate, undefined)
  assert.equal(f.git.target(), undefined)
  assert.deepEqual(await f.open().planner.run(), plan)
})

test('recovery invalidates a symbolic destination even when it resolves to the approved SHA', async (t) => {
  const f = fixture(t)
  const decision = approve(await f.planner.run())
  const integrate = f.git.integrate.bind(f.git)
  f.git.integrate = (...args) => {
    integrate(...args)
    throw new Error('Lost result')
  }
  assert.throws(() => f.planner.decide(decision), /Lost result/)
  f.git.integrate = integrate
  const sha = f.git.target()
  assert.ok(sha)
  const alias = 'refs/forgecrade/private/other'
  f.cmd('update-ref', alias, sha)
  f.cmd('symbolic-ref', destination, alias)
  const ref = join(f.git.toy.repo, '.git', destination)
  const before = statSync(ref, { bigint: true })
  const recovered = await f.open().planner.run()
  assert.equal(recovered.status, 'invalidated')
  assert.deepEqual(f.planner.decide(decision), recovered)
  assert.equal(f.journal.events().at(-1)?.kind, 'invalidated')
  assert.equal(f.cmd('symbolic-ref', '--no-recurse', destination), alias)
  assert.equal(f.cmd('rev-parse', destination), sha)
  const after = statSync(ref, { bigint: true })
  assert.deepEqual([after.ino, after.ctimeNs], [before.ino, before.ctimeNs])
})
