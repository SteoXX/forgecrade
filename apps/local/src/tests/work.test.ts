import { test, type TestContext } from 'node:test'
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { restore, snapshot } from '../archive.js'
import {
  cpSync,
  copyFileSync,
  mkdirSync,
  readFileSync,
  mkdtempSync,
  writeFileSync,
  rmSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { workFiles, workRef, IntakeCommand, type TextSelection } from '@forgecrade/contracts'
import { projectState, validateWork } from '@forgecrade/domain'
import { inventory, Store } from '@forgecrade/store'
import { setTimeout as delay } from 'node:timers/promises'
import { histories, records } from '../archive-inventory.js'
import { Workflows } from '../workflow.js'
import { env, gitOptions, checkProvider, LocalProjects, ProviderStop } from '@forgecrade/runtime'
import { Projects } from '../projects.js'
import { textRepository, namespacesAvailable } from './project-fixture.js'

async function setup(t: TestContext, which = 2) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-work-'))
  const sample = textRepository(root, 'Letters')
  const { sha } = sample
  const store = new Store(join(root, 'state.sqlite'))
  const git = new LocalProjects(root, root)
  const service = new Projects(store.projects, git, new AbortController().signal)
  t.after(async () => {
    await service.wait()
    store.close()
    rmSync(root, { recursive: true, force: true })
  })
  const { id: project } = await service.register({
    key: randomUUID(),
    root: git.scope,
    name: 'Letters',
  })
  const state = () => store.projects.read(git.scope, project).state
  const scoped = () => ({ project, key: randomUUID(), version: state().version })
  await service.command(project, { ...scoped(), action: 'configure', profile: 'test' })
  const selection: TextSelection = {
    operations: which === 0 ? ['spaces'] : which === 1 ? ['upper'] : ['spaces', 'upper'],
    files: [...workFiles],
    input: '  Alba  blu ',
    expected: which === 0 ? 'Alba blu' : which === 1 ? '  ALBA  BLU ' : 'ALBA BLU',
  }
  const run = randomUUID()
  const start = {
    ...scoped(),
    key: run,
    action: 'start',
    profile: 'test',
    request: 'Prepara il titolo della scheda secondo l’esempio.',
    criteria: 'Il titolo deve risultare ' + JSON.stringify(selection.expected),
    sha,
    branch: 'main',
    priority: 'normal',
    seconds: 5,
    question: '',
  } as const
  const intake = (await service.command(project, start)).runs[0]
  assert.equal(intake?.proposal, undefined)
  const compose = { ...scoped(), action: 'compose', run, sha, selection } as const
  const ready = (await service.command(project, compose)).runs[0]
  assert.ok(ready?.proposal)
  const launch = {
    ...scoped(),
    action: 'launch',
    run,
    sha,
    mode: 'local',
    plan: ready.proposal,
  } as const
  const flow = () => state().runs[0]?.workflow
  return {
    root,
    project,
    store,
    sample,
    git,
    service,
    sha,
    run,
    ready,
    launch,
    scoped,
    flow,
    compose,
    start,
  }
}

test('planner rejects invalid edges, cycles, excess grants, budgets and ambiguous outputs before reservation', async (t) => {
  const { ready, launch, project, service, flow } = await setup(t)
  const plan = launch.plan
  for (const change of [
    'missing',
    'cycle',
    'overlap',
    'duplicate',
    'scope',
    'budget',
    'parallel',
    'command',
  ]) {
    const copy = structuredClone(plan)
    const [first, second, examples] = copy.nodes
    assert.ok(first && second && examples)
    if (change === 'missing') copy.nodes.splice(0, 1)
    if (change === 'cycle') first.needs = ['upper']
    if (change === 'overlap') second.needs = []
    if (change === 'duplicate') second.id = first.id
    if (change === 'scope') examples.writes = ['index.mjs']
    if (change === 'budget') copy.seconds = 15
    if (change === 'parallel') copy.parallel = 3
    if (change === 'command') Object.assign(first, { command: 'node' })
    assert.throws(() => validateWork(ready, copy, project))
    await assert.rejects(service.command(project, { ...launch, plan: copy }))
    assert.equal(flow(), undefined)
  }
  assert.equal(IntakeCommand.safeParse({ ...launch, model: 'other' }).success, false)
  await assert.rejects(service.command(project, { ...launch, mode: 't3' }))
  assert.equal(flow(), undefined)
})

test('verified parents, regression finding, repair, independent review and one local ref', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { run, launch, project, service, flow, scoped, sample, sha, store } = await setup(t)
  const before = sample.snapshot()
  await service.command(project, launch)
  await service.wait()
  const work = flow()
  assert.ok(work)
  assert.equal(
    work.status,
    'gate',
    JSON.stringify(work.attempts.map((a) => [a.task, a.outcome?.verdict])),
  )
  const [spaces, examples, upper, qa, fix, retest, review] = work.attempts
  assert.ok(spaces && examples && upper && qa && fix && retest && review && work.gate)
  assert.equal(spaces.input, sha)
  assert.equal(examples.input, sha)
  assert.ok(examples.startedAt <= (spaces.finishedAt ?? 0))
  assert.equal(upper.input, spaces.outcome?.commit)
  assert.deepEqual(qa.parents, [upper.outcome?.commit, examples.outcome?.commit])
  assert.equal(qa.outcome?.verdict, 'logic')
  assert.equal(fix.input, qa.input)
  assert.equal(fix.number, 2)
  assert.equal(retest.input, fix.outcome?.commit)
  assert.equal(review.input, retest.input)
  assert.equal(review.outcome?.verdict, 'approved')
  assert.equal(work.gate.candidate, review.input)
  const decision = {
    ...scoped(),
    action: 'decide',
    run,
    choice: 'approve',
    gate: work.gate,
  } as const
  await assert.rejects(
    service.command(project, { ...decision, gate: { ...work.gate, candidate: sha } }),
  )
  assert.deepEqual(sample.snapshot(), before)
  await service.command(project, decision)
  await service.wait()
  assert.equal(flow()?.status, 'delivered')
  await service.command(project, decision)
  assert.equal(sample.git('rev-parse', workRef(run)), work.gate.candidate)
  assert.equal(sample.git('rev-parse', 'HEAD'), sha)
  assert.deepEqual(sample.snapshot().slice(1), before.slice(1))
  const backup = store.backup()
  try {
    backup.restore()
  } finally {
    backup.dispose()
  }
})

test('an operator stop and replay never redispatch reserved work', async (t) => {
  const { service, store, project, launch, scoped, flow, run, git } = await setup(t)
  await service.command(project, launch)
  const pause = { ...scoped(), action: 'pause', run } as const
  await assert.rejects(service.command(project, { ...pause, version: launch.version }))
  await service.command(project, pause)
  await service.wait()
  const stopped = flow()
  assert.equal(stopped?.status, 'paused')
  assert.equal(stopped?.reason, 'stopped')
  const next = new Projects(store.projects, git, new AbortController().signal)
  next.recover()
  await next.command(project, launch)
  await next.wait()
  assert.deepEqual(flow(), stopped)
  await assert.rejects(next.command(project, { ...launch, ...scoped() }))
})
test('unconfirmed reservation is held across recovery and configuration cannot change mid-run', async (t) => {
  const { store, project, launch, scoped, flow, run, git, service, sha } = await setup(t)
  store.projects.command(git.scope, launch, () => {})
  store.projects.step(git.scope, project, run, () => ({
    kind: 'reserve',
    attempt: { task: 'spaces', input: sha, parents: [sha], number: 1, id: randomUUID() },
  }))
  await assert.rejects(service.command(project, { ...scoped(), action: 'reset' }))
  service.recover()
  service.recover()
  await service.command(project, launch)
  assert.equal(flow()?.status, 'paused')
  assert.equal(flow()?.attempts.length, 1)
  assert.equal(flow()?.attempts[0]?.outcome, undefined)
})
test('drift in a reviewed worktree withdraws delivery and preserves commits', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { store, project, launch, scoped, flow, run, sample, service, root } = await setup(t, 1)
  const before = sample.snapshot()
  await service.command(project, launch)
  await service.wait()
  const work = flow()
  assert.ok(work?.gate)
  const attempt = work.attempts[0]
  assert.ok(attempt)
  writeFileSync(join(root, 'workflows', run, attempt.id, 'index.mjs'), '// changed draft\n')
  const observed = await service.read(project)
  assert.equal(observed.runs[0]?.workflow?.status, 'paused')
  await assert.rejects(
    service.command(project, {
      ...scoped(),
      action: 'decide',
      run,
      gate: work.gate,
      choice: 'approve',
    }),
  )
  assert.equal(flow()?.reason, 'conflict')
  assert.deepEqual(flow()?.attempts, work.attempts)
  assert.deepEqual(sample.snapshot(), before)
  assert.ok(store.version)
})
test('two verified corrections exhaust the allowance and survive journal replay', async (t) => {
  const { store, git, project, launch, run, flow, sha } = await setup(t, 0)
  const journal = store.projects
  journal.command(git.scope, launch, () => {})
  const write = (
    task: 'spaces' | 'examples' | 'qa',
    number: number,
    parents: string[],
    input: string,
    commit: string,
  ) => {
    const id = randomUUID()
    journal.step(git.scope, project, run, () => ({
      kind: 'reserve',
      attempt: { task, id, number, parents, input },
    }))
    journal.step(git.scope, project, run, () => ({
      kind: 'finish',
      outcome:
        task === 'qa'
          ? { id, commit, verdict: 'logic', durationMs: 5000, exit: 1 }
          : { id, commit, verdict: 'written' },
    }))
  }
  const first = '1'.repeat(40),
    examples = '2'.repeat(40),
    joined = '3'.repeat(40)
  write('spaces', 1, [sha], sha, first)
  write('examples', 1, [sha], sha, examples)
  write('qa', 1, [first, examples], joined, joined)
  let previous = joined
  for (const n of [2, 3]) {
    const fixed = String(n + 2).repeat(40)
    write('spaces', n, [previous], previous, fixed)
    write('qa', n, [fixed], fixed, fixed)
    previous = fixed
  }
  assert.equal(flow()?.reason, 'exhausted')
  assert.throws(() => write('spaces', 1, [previous], previous, first))
  assert.equal(flow()?.attempts.length, 7)
  const backup = store.backup()
  try {
    backup.restore()
  } finally {
    backup.dispose()
  }
})
test('stop remains scoped to the displayed run after reservations advance its version', async (t) => {
  const { store, git, service, project, launch, run, scoped, flow, sha } = await setup(t)
  store.projects.command(git.scope, launch, () => {})
  const pause = { ...scoped(), action: 'pause', run } as const
  for (const task of ['spaces', 'examples'] as const)
    store.projects.step(git.scope, project, run, () => ({
      kind: 'reserve',
      attempt: { task, input: sha, parents: [sha], number: 1, id: randomUUID() },
    }))
  await assert.rejects(service.command(project, { ...pause, version: launch.version }))
  await service.command(project, pause)
  assert.equal(flow()?.reason, 'stopped')
  assert.equal(flow()?.attempts.length, 2)
})

test('persisted proposal is replayed without consulting the repository or accepting a new graph', async (t) => {
  const { compose, ready, store, service, project, git, launch, flow, scoped } = await setup(t)
  const { events, state } = store.projects.read(git.scope, project)
  const stored = events.at(-1)?.data
  assert.ok(stored && 'resolution' in stored && 'proposal' in stored.resolution)
  assert.deepEqual(stored.resolution.proposal, ready.proposal)
  assert.equal(ready.proposal?.binding?.validator, 2)
  assert.equal(ready.proposal?.binding?.planner, 2)
  assert.equal((await service.command(project, compose)).version, state.version)
  await assert.rejects(
    service.command(project, {
      ...compose,
      selection: { ...compose.selection, expected: 'Altro' },
    }),
  )
  await assert.rejects(service.command(project, { ...compose, ...scoped() }))
  assert.equal(IntakeCommand.safeParse(stored).success, false)
  const binding = launch.plan.binding
  assert.ok(binding)
  for (const delta of [
    { project: randomUUID() },
    { run: randomUUID() },
    { validator: 3 },
    { planner: 3 },
    { sha: 'd'.repeat(40) },
    { selection: { ...binding.selection, expected: 'Altro' } },
  ]) {
    const plan = { ...launch.plan, binding: { ...binding, ...delta } }
    assert.throws(() => validateWork(ready, plan, project))
  }
  assert.equal(flow(), undefined)
  const backup = store.backup()
  try {
    backup.restore()
  } finally {
    backup.dispose()
  }
})
test('unresolved operations, files, source and example cannot dispatch even a base check', async (t) => {
  const { start, compose, project, service, scoped, store, git, launch } = await setup(t)
  const run = randomUUID()
  await service.command(project, { ...start, ...scoped(), key: run })
  for (const selection of [
    { ...compose.selection, operations: [] },
    { ...compose.selection, files: [] },
    { ...compose.selection, files: ['label.mjs', 'label.test.mjs'] },
    { ...compose.selection, files: ['index.mjs', 'label.test.mjs'] },
    { ...compose.selection, expected: 'Diverso' },
    { ...compose.selection, operations: ['trim', 'spaces'] },
  ]) {
    const command = IntakeCommand.parse({ ...compose, ...scoped(), run, selection })
    const state = await service.command(project, command)
    const pending = state.runs[0]
    assert.equal(pending?.status, 'needs_input')
    assert.equal(pending?.proposal, undefined)
    assert.equal(pending?.workflow, undefined)
    await assert.rejects(service.command(project, { ...launch, ...scoped(), run }))
    await assert.rejects(
      service.command(project, {
        ...scoped(),
        action: 'authorize',
        run,
        sha: start.sha,
        profile: 'test',
      }),
    )
  }
  assert.ok(store.projects.read(git.scope, project).events.every((e) => e.data.action !== 'step'))
  const resolved = await service.command(project, {
    ...compose,
    ...scoped(),
    run,
    selection: {
      operations: ['trim', 'lower'],
      files: [...workFiles],
      input: ' A  B ',
      expected: 'a  b',
    },
  })
  assert.deepEqual(
    resolved.runs[0]?.proposal?.nodes.map((n) => n.id),
    ['trim', 'lower', 'examples', 'qa', 'review'],
  )
})

test('Fastify binds composition, launch, pause and decision to the registered project', async (t) => {
  const { project: a, store, service, git, root, launch, compose, flow } = await setup(t)
  textRepository(root, 'Other')
  const { id: b } = await service.register({ root: git.scope, key: randomUUID(), name: 'Other' })
  const { createServer } = await import('../server.js')
  const { dashboard } = await import('../dashboard.js')
  const { project } = await import('../service.js')
  const { TaskService } = await import('../task.js')
  const { ToyRepository, ToyPeer, InvoiceRepository } = await import('@forgecrade/runtime')
  const toy = new ToyRepository(git.root)
  const task = new TaskService(store.journal, toy, new ToyPeer(toy))
  const board = dashboard(task, store.plans, new InvoiceRepository(git.root))
  const app = createServer(
    (id) => store.project(id),
    project,
    4317,
    task,
    board,
    undefined,
    service,
  )
  const host = '127.0.0.1:4317'
  const path = '/api/beta/projects'
  try {
    const page = await app.inject({
      url: '/beta',
      headers: { host, 'sec-fetch-mode': 'navigate', 'sec-fetch-dest': 'document' },
    })
    const cookie = String(page.headers['set-cookie']).split(';')[0]
    assert.ok(cookie?.startsWith('forgecrade_beta='))
    const headers = {
      host,
      cookie,
      origin: 'http://' + host,
      'sec-fetch-site': 'same-origin',
      'content-type': 'application/json',
      'x-forgecrade': 'projects-v1',
    }

    const post = (id: string, payload: object) =>
      app.inject({ method: 'POST', url: path + '/' + id, headers, payload })
    for (const payload of [
      compose,
      launch,
      { action: 'pause', run: launch.run, key: randomUUID(), version: 1, project: a },
      {
        action: 'decide',
        run: launch.run,
        key: randomUUID(),
        version: 1,
        project: a,
        gate: { id: randomUUID(), candidate: launch.sha, expiresAt: Date.now() + 10000 },
        choice: 'approve',
      },
    ]) {
      const wrong = await post(b, payload)
      assert.equal(wrong.statusCode, 409)
      assert.equal(wrong.json().code, 'scope_mismatch')
      assert.equal(
        (await post(b, { ...payload, key: randomUUID(), project: b, version: 1 })).statusCode,
        409,
      )
    }
    const replay = await post(a, compose)
    assert.equal(replay.statusCode, 200)
    assert.deepEqual(replay.json().runs[0].proposal, launch.plan)
    assert.equal(
      (await post(a, { ...compose, resolution: { proposal: launch.plan } })).statusCode,
      400,
    )
    assert.equal(
      (
        await post(a, {
          ...launch,
          plan: { ...launch.plan, binding: { ...launch.plan.binding, project: b } },
        })
      ).statusCode,
      409,
    )
    const other = await app.inject({ url: path + '/' + b, headers: { host, cookie } })
    assert.equal(other.statusCode, 200)
    assert.equal(other.json().version, 1)
    assert.ok(!other.body.includes(launch.run))
    assert.equal(flow(), undefined)
  } finally {
    await app.close()
  }
})
test('unversioned historical launches replay from their recorded graph only', async (t) => {
  const { store, git, project, launch, run, start, service } = await setup(t, 1)
  const { entry, events } = store.projects.read(git.scope, project)
  const { binding: _binding, ...oldPlan } = launch.plan
  const oldStart = {
    ...start,
    request: 'Converti in maiuscolo.',
    criteria: 'Converti le lettere in maiuscolo senza cambiare gli spazi.',
  }
  const at = events.at(-1)?.at ?? Date.now()
  const oldData = [
    ...events.slice(0, 1),
    { version: 3, at, data: oldStart },
    { version: 4, at, data: { ...launch, version: 3, plan: oldPlan } },
    {
      version: 5,
      at,
      data: { action: 'pause' as const, version: 4, project, run, key: randomUUID() },
    },
  ]
  const historical = projectState(entry, oldData).runs[0]
  assert.deepEqual(historical?.workflow?.plan, oldPlan)
  assert.equal(historical?.workflow?.status, 'paused')
  assert.equal(projectState(entry, oldData.slice(0, 2)).runs[0]?.proposal, undefined)
  await assert.rejects(service.command(project, { ...launch, plan: oldPlan }))
})

test('lost publication acknowledgement is reconciled from the exact ref only once', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { service, store, project, launch, scoped, flow, run, git, sample } = await setup(t, 1)
  const { WorkGit } = await import('../work-git.js')
  const original = WorkGit.prototype.publish
  let publishes = 0
  t.mock.method(
    WorkGit.prototype,
    'publish',
    async function (this: InstanceType<typeof WorkGit>, ...args: Parameters<typeof original>) {
      publishes++
      await original.apply(this, args)
      throw new Error('Controlled confirmation loss after ref transaction')
    },
  )
  await service.command(project, launch)
  await service.wait()
  const gate = flow()?.gate
  assert.ok(gate)
  const cmd = { ...scoped(), action: 'decide', run, choice: 'approve', gate } as const
  await service.command(project, cmd)
  await service.wait()
  assert.equal(flow()?.pendingDelivery, true)
  assert.equal(flow()?.status, 'paused')
  const next = new Projects(store.projects, git, new AbortController().signal)
  next.recover()
  await Promise.all([next.read(project), next.read(project)])
  assert.equal(flow()?.status, 'delivered')
  await next.command(project, cmd)
  assert.equal(publishes, 1)
  assert.equal(sample.git('rev-parse', workRef(run)), gate.candidate)
  assert.equal(
    store.projects
      .read(git.scope, project)
      .events.filter((e) => e.data.action === 'step' && e.data.step.kind === 'delivered').length,
    1,
  )
})

test('verified archive includes detached inputs, review, branch and private history without the project checkout', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { root, service, project, launch, scoped, flow, run, git, sample } = await setup(t, 2)
  const { snapshot, restore } = await import('../archive.js')
  const { execFileSync } = await import('node:child_process')
  const { readFileSync, readdirSync, unlinkSync, mkdirSync, renameSync } = await import('node:fs')
  const { acquireDirectory } = await import('@forgecrade/runtime')
  const { closeSync } = await import('node:fs')
  await service.command(project, launch)
  await service.wait()
  const gate = flow()?.gate
  assert.ok(gate)
  await service.command(project, { ...scoped(), action: 'decide', run, choice: 'approve', gate })
  await service.wait()
  assert.equal(flow()?.status, 'delivered')
  const before = sample.snapshot()
  const fd = acquireDirectory(root, undefined, true)
  try {
    assert.throws(() => snapshot(root))
  } finally {
    closeSync(fd)
  }
  const unrelated = join(root, 'workflows', run, 't3-home')
  mkdirSync(unrelated)
  writeFileSync(join(unrelated, 'ignore-me.txt'), 'excluded fixture')
  const first = snapshot(root)
  const second = snapshot(root)
  assert.notEqual(first.digest, second.digest)
  assert.equal(first.repositories, 1)
  assert.throws(() => restore(root, first.digest, '0'.repeat(64)))
  const restored = restore(root, first.digest, git.scope)
  const target = join(root, 'restored', restored.folder)
  const repo = join(target, 'workflows', run, 'repo.git')
  assert.equal(
    execFileSync('git', ['rev-parse', workRef(run)], { cwd: repo, encoding: 'utf8' }).trim(),
    gate.candidate,
  )
  for (const a of flow()?.attempts ?? []) {
    assert.ok(a.outcome)
    execFileSync('git', ['cat-file', '-e', a.outcome.commit], { cwd: repo })
  }
  assert.ok(!readdirSync(target, { recursive: true }).some((p) => String(p).includes('ignore-me')))
  const history = readFileSync(join(target, 'HISTORY.json'))
  assert.deepEqual(sample.snapshot(), before)
  renameSync(sample.repo, join(root, 'OfflineLetters'))
  const archive = join(root, 'snapshots', second.digest)
  const file = join(archive, 'objects-0.pack')
  const original = readFileSync(file)
  unlinkSync(file)
  assert.throws(() => restore(root, second.digest, git.scope))
  writeFileSync(file, original.subarray(1))
  assert.throws(() => restore(root, second.digest, git.scope))
  assert.deepEqual(readdirSync(join(root, 'restored')), [restored.folder])
  assert.notEqual(restore(root, first.digest).folder, restored.folder)
  assert.deepEqual(readFileSync(join(target, 'HISTORY.json')), history)
})

test('a committed attempt without a recorded outcome stays uncertain in private history', async (t) => {
  const { WorkGit } = await import('../work-git.js')
  const { snapshot, restore } = await import('../archive.js')
  const { execFileSync } = await import('node:child_process')
  const { root, project, service, launch, flow, run, git, sample } = await setup(t, 1)
  const before = sample.snapshot()
  const record = WorkGit.prototype.record
  let saved: string | undefined
  t.mock.method(
    WorkGit.prototype,
    'record',
    async function (this: InstanceType<typeof WorkGit>, ...args: Parameters<typeof record>) {
      const sha = await record.apply(this, args)
      if (args[1].task === 'upper') {
        saved = sha
        throw new Error('Controlled interruption after local commit')
      }
      return sha
    },
  )
  await service.command(project, launch)
  await service.wait()
  const attempt = flow()?.attempts.find((a) => a.task === 'upper')
  assert.ok(attempt && saved)
  assert.equal(attempt.outcome, undefined)
  assert.equal(flow()?.status, 'paused')
  const backup = snapshot(root)
  const restored = restore(root, backup.digest, git.scope)
  assert.equal(restored.unresolved, 1)
  assert.equal(
    execFileSync('git', ['rev-parse', 'refs/forgecrade/attempts/' + attempt.id], {
      cwd: join(root, 'restored', restored.folder, 'workflows', run, 'repo.git'),
      encoding: 'utf8',
    }).trim(),
    saved,
  )
  assert.equal((await service.read(project)).runs[0]?.workflow?.status, 'paused')
  assert.deepEqual(sample.snapshot(), before)
})

test('archive replays a legacy audit veto as OTHER, still bound to the exact candidate and turn', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { root, service, project, launch, store, flow, git, run } = await setup(t, 1)
  const copy = join(root, 'history')
  mkdirSync(copy)
  const file = join(copy, 'state.sqlite')
  const seed = store.backup()
  try {
    copyFileSync(seed.file, file)
  } finally {
    seed.dispose()
  }
  await service.command(project, launch)
  await service.wait()
  const plan = flow()
  assert.ok(plan?.gate)
  // Replay the local fixture's commits in an isolated journal with synthetic
  // provider receipts. No provider session or dispatch is involved.
  const path = join(copy, 'workflows', run)
  const repo = join(path, 'repo')
  const receipts = join(path, 't3-receipts')
  mkdirSync(receipts, { recursive: true })
  cpSync(join(root, 'workflows', run, 'repo'), repo, { recursive: true })
  const history = new Store(file)
  const journal = history.projects
  try {
    journal.command(git.scope, { ...launch, mode: 't3' }, () => {})
    for (const { id, task, number, parents, input, outcome } of plan.attempts) {
      assert.ok(outcome)
      journal.step(git.scope, project, run, () => ({
        kind: 'reserve',
        attempt: { id, task, number, parents, input },
      }))
      if (task === 'qa') {
        journal.step(git.scope, project, run, () => ({ kind: 'finish', outcome }))
        continue
      }
      const role = task === 'review' ? 'audit' : task === 'examples' ? 'examples' : 'module'
      const key = id + '-' + role
      const now = Date.now()
      const turn = {
        inputSha: input,
        projectId: 'toy',
        threadId: id,
        runId: randomUUID(),
        worktree: role,
        startedAt: now,
        completedAt: now,
      }
      const intent = { version: 1, key, sha: input, model: 'gpt-6-luna', dispatchVersion: 2 }
      const output = task === 'review' ? 'REJECT ' + input : 'DONE'
      execFileSync(
        'git',
        [...gitOptions, 'update-ref', 'refs/heads/factory/' + id + '/' + role, input],
        { cwd: repo, env },
      )
      writeFileSync(join(receipts, key + '.intent'), JSON.stringify(intent))
      writeFileSync(join(receipts, key + '.receipt'), JSON.stringify({ turn, output }))
      journal.step(git.scope, project, run, () => ({
        kind: 'finish',
        outcome:
          task === 'review'
            ? { id, commit: input, turn, verdict: 'rejected', reason: 'OTHER' }
            : { ...outcome, turn },
      }))
    }
  } finally {
    history.close()
  }
  const report = restore(copy, snapshot(copy).digest)
  assert.equal(report.unresolved, 1)
  const target = join(copy, 'restored', report.folder)
  const state = inventory(join(target, 'state.sqlite'))
  const work = state.projects[0]?.runs[0]?.workflow
  assert.equal(work?.reason, 'rejected')
  assert.equal(work?.attempts.at(-1)?.outcome?.reason, 'OTHER')
  const data = records.parse(JSON.parse(readFileSync(join(target, 'records.json'), 'utf8')))
  const audit = data.receipts.at(-1)?.receipt
  assert.ok(audit)
  const veto = 'REJECT ' + plan.gate.candidate
  assert.equal(audit.output, veto)
  audit.output = veto + ' OTHER'
  assert.equal(histories(state, data).unresolved, 1)
  for (const output of [
    'REJECT ' + launch.sha,
    'APPROVE ' + plan.gate.candidate,
    veto + ' TESTS',
  ]) {
    audit.output = output
    assert.throws(() => histories(state, data))
  }
  audit.output = veto
  audit.turn.runId = randomUUID()
  assert.throws(() => histories(state, data))
})

for (const reporter of ['upper', 'examples'])
  for (const peer of ['waiting', 'sent', 'failed', 'rate_limit'])
    test('quota from ' + reporter + ' fences a parallel peer: ' + peer, async (t) => {
      const { store, git, service, launch, flow, project } = await setup(t, 1)
      let release = () => {}
      const barrier = new Promise<void>((resolve) => {
        release = resolve
      })
      const entered: string[] = [],
        sent: string[] = []
      let fencedInline = false
      let sibling: AbortSignal | undefined
      const worker = new Workflows(
        store.projects,
        git,
        new AbortController().signal,
        false,
        undefined,
        async ({ a, signal, guard, onStop }) => {
          entered.push(a.task)
          if (a.task === reporter) {
            guard()
            sent.push(a.task)
            await Promise.resolve()
            if (peer === 'failed') throw new ProviderStop('quota')
            try {
              checkProvider({ code: 'usage_limit_reached' }, onStop)
            } finally {
              fencedInline = signal.aborted
            }
            throw new Error('Missing stop')
          }
          sibling = signal
          if (peer === 'failed') throw new Error('Unconfirmed peer')
          if (peer === 'rate_limit') {
            guard()
            sent.push(a.task)
            await Promise.resolve()
            checkProvider({ code: 'rate_limit' }, onStop)
          }
          if (peer === 'sent') {
            guard()
            sent.push(a.task)
          }
          await barrier
          guard()
          sent.push(a.task)
          throw new Error('Late authorization')
        },
      )
      store.projects.command(git.scope, launch, () => worker.guard(launch))
      worker.start(launch)
      try {
        for (let i = 0; i < 300 && flow()?.status !== 'paused'; i++) await delay(10)
        assert.equal(flow()?.reason, 'quota')
        assert.equal(sibling?.aborted, true)
        if (peer !== 'failed') assert.equal(fencedInline, true)
        assert.equal(flow()?.attempts.length, 2)
      } finally {
        release()
        await worker.wait()
      }
      service.recover()
      await service.command(project, launch)
      await service.wait()
      assert.deepEqual(entered.sort(), ['examples', 'upper'])
      assert.deepEqual(
        sent.sort(),
        peer === 'sent' || peer === 'rate_limit' ? ['examples', 'upper'] : [reporter],
      )
      assert.equal(flow()?.reason, 'quota')
      assert.deepEqual(
        flow()?.attempts.map((a) => a.outcome),
        [undefined, undefined],
      )
    })

test('rate limit remains the reason when cancellation stops observation before a quota report', async (t) => {
  const { store, git, service, launch, flow, project } = await setup(t, 1)
  const sent: string[] = [],
    observed: string[] = []
  const worker = new Workflows(
    store.projects,
    git,
    new AbortController().signal,
    false,
    undefined,
    async ({ a, guard, signal, onStop }) => {
      guard()
      sent.push(a.task)
      await Promise.resolve()
      // Both requests have left. The quota response would be observed one tick later.
      if (a.task === 'examples') await Promise.resolve()
      signal.throwIfAborted()
      const code = a.task === 'examples' ? 'usage_limit_reached' : 'rate_limit'
      observed.push(code)
      checkProvider({ code }, onStop)
      throw new Error('Expected provider stop')
    },
  )
  store.projects.command(git.scope, launch, () => worker.guard(launch))
  worker.start(launch)
  await worker.wait()
  service.recover()
  await service.command(project, launch)
  await service.wait()
  assert.deepEqual(sent.sort(), ['examples', 'upper'])
  assert.deepEqual(observed, ['rate_limit'])
  assert.equal(flow()?.reason, 'rate_limit')
  assert.equal(flow()?.status, 'paused')
  assert.deepEqual(
    flow()?.attempts.map((a) => a.outcome),
    [undefined, undefined],
  )
})
