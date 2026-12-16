import { test, type TestContext } from 'node:test'
import assert from 'node:assert/strict'
import { createHash, randomUUID } from 'node:crypto'
import { execFileSync, spawnSync } from 'node:child_process'
import { restore, snapshot } from '../archive.js'
import {
  cpSync,
  closeSync,
  readdirSync,
  lstatSync,
  existsSync,
  symlinkSync,
  copyFileSync,
  mkdirSync,
  readFileSync,
  mkdtempSync,
  writeFileSync,
  rmSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { workFiles, workRef, IntakeCommand, type TextSelection } from '@forgecrade/contracts'
import { projectState, validateWork } from '@forgecrade/domain'
import { inventory, Store } from '@forgecrade/store'
import { setTimeout as delay } from 'node:timers/promises'
import { histories, records } from '../archive-inventory.js'
import { Workflows } from '../workflow.js'
import { WorkGit } from '../work-git.js'
import { binding, performWork, InconclusiveQA, workerGit } from '../work-provider.js'
import { observeWorker } from '../worker-observer.js'
import { correctedSuite, disputedInputs } from '../test-finding.js'
import {
  type T3PlanPort,
  acquireDirectory,
  env,
  gitOptions,
  checkProvider,
  LocalProjects,
  ProviderStop,
} from '@forgecrade/runtime'
import { Projects } from '../projects.js'
import { textRepository, namespacesAvailable } from './project-fixture.js'

async function setup(t: TestContext, which = 2, layout = false) {
  const temp = mkdtempSync(join(tmpdir(), 'forgecrade-work-'))
  const root = layout ? join(temp, '.forgecrade', 't3-plan') : temp
  if (layout) mkdirSync(root, { recursive: true })
  const sample = textRepository(root, 'Letters')
  const { sha } = sample
  const store = new Store(join(root, 'state.sqlite'))
  const git = new LocalProjects(root, root)
  const service = new Projects(store.projects, git, new AbortController().signal)
  let closed = false
  const stopStore = async () => {
    await service.wait()
    if (!closed) store.close()
    closed = true
  }
  t.after(async () => {
    await stopStore()
    rmSync(temp, { recursive: true, force: true })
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
    stopStore,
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

const lowerSuite = `import test from 'node:test';
import assert from 'node:assert/strict';
import { format } from './index.mjs';
test('letters', () => { assert.equal(format('AbC'), 'abc'); });
test('symbols', () => {
 const value = ' A\\tB\\nC!  123-Ä ';
 assert.equal(format(value), ' a\\tb\\nc!  123-Ä ');
});
`
const repaired = lowerSuite.replace("123-Ä ');", "123-ä ');")
const lowerSelection: TextSelection = {
  operations: ['lower'],
  files: [...workFiles],
  input: ' AbC ',
  expected: ' abc ',
}

test('test repair requires a provable literal disagreement and preserves every input', () => {
  assert.deepEqual(disputedInputs(lowerSelection, lowerSuite), ['AbC', ' A\tB\nC!  123-Ä '])
  assert.equal(correctedSuite(lowerSelection, lowerSuite, repaired), true)
  for (const change of [
    repaired.replace('AbC', 'ABC'),
    repaired.split("test('symbols'")[0] ?? '',
    lowerSuite,
    repaired.replace('abc', 'ABC'),
  ])
    assert.equal(correctedSuite(lowerSelection, lowerSuite, change), false)
  for (const suite of [
    repaired,
    lowerSuite + '// uncertain',
    lowerSuite.replace('assert.equal', 'assert.deepEqual'),
    lowerSuite.replace('format(value)', 'format(value.trim())'),
  ])
    assert.equal(disputedInputs(lowerSelection, suite), undefined)
})

test('real runner distinguishes a test fault, uncertain test, module failure and unavailable stage', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { root, ready, sha, sample } = await setup(t, 1)
  const proposal = structuredClone(ready.proposal)
  assert.ok(proposal?.binding)
  proposal.binding.selection = lowerSelection
  const run = { ...ready, proposal, selection: lowerSelection }
  const before = sample.snapshot()
  const qa = async (module: string, suite: string) => {
    const a = { id: randomUUID(), input: sha, task: 'qa' as const, number: 1, parents: [sha] }
    const git = new WorkGit(join(root, 'workflows', run.id), sample.repo, run)
    t.mock.method(git, 'checkout', async () => join(git.root, a.id))
    t.mock.method(git, 'inspect', async () => [module, suite])
    return performWork({
      run,
      git: workerGit(git, a),
      a,
      signal: new AbortController().signal,
      guard() {},
      onStop() {},
    })
  }
  const good = 'export const format=s=>s.toLowerCase()'
  assert.equal((await qa(good, lowerSuite)).verdict, 'test_fault')
  // An extra intake example would hide a first-call defect on the suite's own input.
  const firstCall = "let n=0;export const format=s=>n++===0 && s==='AbC'?'Abc':s.toLowerCase()"
  await assert.rejects(
    qa(firstCall, lowerSuite),
    (e) => e instanceof InconclusiveQA && e.stage === 'qa_generated',
  )
  const repeated = lowerSuite.replace(
    "const value = ' A\\tB\\nC!  123-Ä ';",
    "const value = 'AbC';",
  )
  assert.deepEqual(disputedInputs(lowerSelection, repeated), ['AbC', 'AbC'])
  await assert.rejects(
    qa(
      'let prior;export function format(s){const same=prior===s; prior=s;return same?s:s.toLowerCase()}',
      repeated,
    ),
    (e) => e instanceof InconclusiveQA && e.stage === 'qa_generated',
  )
  assert.equal((await qa(good, repaired)).verdict, 'passed')
  assert.equal((await qa('export const format=s=>s', lowerSuite)).verdict, 'logic')
  for (const suite of [
    lowerSuite + '// arbitrary helper',
    'import test from "node:test"; test("empty",()=>{ throw Error() })',
  ])
    await assert.rejects(
      qa(good, suite),
      (e) => e instanceof InconclusiveQA && e.stage === 'qa_generated',
    )
  // The module passes the usual cases but violates one of the disputed inputs.
  await assert.rejects(
    qa('export const format=s=>s.includes("Ä")?"":s.toLowerCase()', lowerSuite),
    (e) => e instanceof InconclusiveQA && e.stage === 'qa_generated',
  )
  await assert.rejects(
    qa('export const format =', lowerSuite),
    (e) => e instanceof InconclusiveQA && e.stage === 'qa_acceptance',
  )
  assert.deepEqual(sample.snapshot(), before)
})

test('stateful disagreement pauses before reserving any repair', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { project, launch, service, flow, sample } = await setup(t, 1)
  const before = sample.snapshot()
  const record = WorkGit.prototype.record
  t.mock.method(
    WorkGit.prototype,
    'record',
    function (this: WorkGit, path: string, a: Parameters<typeof record>[1]) {
      if (a.task === 'upper')
        writeFileSync(
          join(path, 'index.mjs'),
          "let count=0;export function format(s){return ++count===1 && s==='blU' ? 'Blue' : s.toUpperCase()}",
        )
      if (a.task === 'examples')
        writeFileSync(
          join(path, 'index.test.mjs'),
          [
            "import test from 'node:test'",
            "import assert from 'node:assert/strict'",
            "import {format} from './index.mjs'",
            "test('blue',()=>assert.equal(format('blU'),'blu'))",
          ].join('\n'),
        )
      return record.call(this, path, a)
    },
  )
  await service.command(project, launch)
  await service.wait()
  assert.equal(flow()?.status, 'paused')
  assert.equal(flow()?.reason, 'qa_generated')
  assert.deepEqual(
    flow()?.attempts.map((a) => [a.task, a.number]),
    [
      ['upper', 1],
      ['examples', 1],
      ['qa', 1],
    ],
  )
  assert.equal(flow()?.gate, undefined)
  assert.deepEqual(sample.snapshot(), before)
})

test('module and test fixes share two rounds across replay, including mixed findings', async (t) => {
  const { store, git, project, launch, run, flow, sha } = await setup(t, 1)
  const journal = store.projects
  journal.command(git.scope, launch, () => {})
  function add(
    task: 'qa' | 'upper' | 'examples',
    number: number,
    parents: string[],
    input: string,
    commit: string,
    finding: 'test_fault' | 'logic' = 'logic',
  ) {
    const id = randomUUID()
    journal.step(git.scope, project, run, () => ({
      kind: 'reserve',
      attempt: { task, id, number, parents, input },
    }))
    journal.step(git.scope, project, run, () => ({
      kind: 'finish',
      outcome:
        task === 'qa'
          ? {
              id,
              commit,
              verdict: finding,
              durationMs: 200,
              exit: 1,
              checks:
                finding === 'test_fault'
                  ? { independent: 0, generated: 1, disputed: 0 }
                  : { independent: 1, generated: null },
            }
          : { id, commit, verdict: 'written' },
    }))
  }
  const m = '1'.repeat(40),
    t1 = '2'.repeat(40),
    q = '3'.repeat(40),
    t2 = '4'.repeat(40),
    m2 = '5'.repeat(40)
  add('upper', 1, [sha], sha, m)
  add('examples', 1, [sha], sha, t1)
  add('qa', 1, [m, t1], q, q, 'test_fault')
  assert.throws(() => add('upper', 2, [q], q, m2))
  assert.throws(() => add('examples', 2, [sha], sha, t2))
  add('examples', 2, [q], q, t2)
  add('qa', 2, [t2], t2, t2)
  add('upper', 2, [t2], t2, m2)
  add('qa', 3, [m2], m2, m2, 'test_fault')
  assert.equal(flow()?.reason, 'exhausted')
  assert.equal(flow()?.gate, undefined)
  assert.throws(() => add('examples', 3, [m2], m2, '6'.repeat(40)))
  const backup = store.backup()
  try {
    backup.restore()
  } finally {
    backup.dispose()
  }
})

async function heldWorker(t: TestContext) {
  const setupRun = await setup(t, 1, true)
  const { root, store, git, sample, launch, project, run, sha, flow } = setupRun
  const original = sample.snapshot()
  const journal = store.projects
  journal.command(git.scope, { ...launch, mode: 't3' }, () => {})
  const a = { task: 'examples' as const, id: randomUUID(), input: sha, parents: [sha], number: 1 }
  journal.step(git.scope, project, run, () => ({ kind: 'reserve', attempt: a }))
  const request = journal.read(git.scope, project).state.runs[0]
  assert.ok(request)
  const area = join(root, 'workflows', run)
  const work = new WorkGit(area, sample.repo, request)
  await work.init()
  const trees = join(area, a.id, 't3-runtime/worktrees/repo')
  mkdirSync(trees, { recursive: true })
  const path = join(trees, 'toy')
  const branch = 'factory/' + a.id + '/examples'
  const privateGit = (...args: string[]) =>
    execFileSync('/usr/bin/git', [...gitOptions, ...args], {
      env,
      cwd: work.repo,
      encoding: 'utf8',
    }).trim()
  privateGit('worktree', 'add', '-q', '-b', branch, path, sha)
  const intent = binding(a)
  const file = join(area, 't3-receipts', intent.key)
  mkdirSync(join(area, 't3-receipts'))
  writeFileSync(file + '.preflight', JSON.stringify({ ...intent, branch }))
  writeFileSync(file + '.intent', JSON.stringify(intent))
  const startedAt = Date.now()
  const interval = { startedAt, completedAt: startedAt }
  const marker = join(area, a.id, 'intervals')
  mkdirSync(marker)
  writeFileSync(join(marker, 'toy.started'), String(startedAt))
  writeFileSync(join(marker, 'toy.json'), JSON.stringify(interval))
  const row = {
    title: 'forgecrade ' + intent.key + ' ' + sha,
    projectId: 'toy',
    threadId: 'thread',
    latestRunId: 'one',
  }
  const thread = {
    ...row,
    branch,
    worktreePath: path,
    status: 'completed',
    model: intent.model,
    providerInstanceId: 'codex',
    runCount: 1,
    pendingRequestCount: 0,
  }
  const detail = {
    thread,
    error: null,
    messages: [{ role: 'assistant', runId: 'one', text: 'DONE' }],
  }
  const rows = [row]
  const calls: string[] = []
  const port: T3PlanPort = {
    worktrees: trees,
    interval: () => interval,
    async cli(args, _, authorize) {
      assert.equal(authorize, undefined)
      calls.push(args[1] ?? '')
      if (args[1] === 'list') return JSON.stringify(rows)
      assert.deepEqual(args, ['thread', 'show', 'thread', '--messages', '8', '--json'])
      return JSON.stringify(detail)
    },
  }
  const ids = [project, run, a.id]
  const read = () => observeWorker(root, git, ids, () => port)
  const record = async () => {
    writeFileSync(
      join(path, 'index.test.mjs'),
      "import test from 'node:test'\ntest('toy',()=>{})\n",
    )
    return work.record(path, a)
  }
  const hold = () =>
    journal.step(git.scope, project, run, () => ({ kind: 'hold', reason: 'ambiguous' }))
  const invariant = () => {
    assert.deepEqual(sample.snapshot(), original)
    assert.equal(flow()?.status, 'paused')
    assert.equal(flow()?.attempts.length, 1)
    assert.equal(flow()?.attempts[0]?.outcome, undefined)
    assert.equal(flow()?.gate, undefined)
    assert.equal(existsSync(file + '.receipt'), false)
    assert.ok(calls.every((c) => c === 'list' || c === 'show'))
  }
  return {
    ...setupRun,
    rows,
    detail,
    path,
    port,
    ids,
    calls,
    record,
    hold,
    read,
    invariant,
    privateGit,
    file,
    area,
    a,
    work,
  }
}

test('worker Git reads require the reserved branch, receipt, checkout and input', async (t) => {
  const { work, path, a, file, detail, calls } = await heldWorker(t)
  const port = workerGit(work, a)
  const { branch } = detail.thread
  assert.throws(() => port.inspect(path, a, a.input))
  await assert.rejects(port.verifyBranch(path, a, branch))
  const now = Date.now()
  const turn = {
    inputSha: a.input,
    projectId: 'toy',
    threadId: 'thread',
    runId: 'one',
    worktree: 'toy',
    startedAt: now,
    completedAt: now,
  }
  writeFileSync(file + '.receipt', JSON.stringify({ turn, output: 'DONE' }))
  await assert.rejects(port.verifyBranch(path, a, 'other'))
  await assert.rejects(port.verifyBranch(path, { ...a, id: randomUUID() }, branch))
  await assert.rejects(port.verifyBranch(work.repo, a, branch))
  await port.verifyBranch(path, a, branch)
  await port.inspect(path, a, a.input)
  assert.throws(() => port.inspect(work.repo, a, a.input))
  assert.throws(() => port.inspect(path, a, 'f'.repeat(40)))
  assert.deepEqual(calls, [])
})

test('suspended writer observation accepts only matching late evidence, without advancing or dispatching', async (t) => {
  const h = await heldWorker(t)
  const {
    read,
    port,
    flow,
    service,
    rows,
    detail,
    privateGit,
    record,
    invariant,
    ids,
    root,
    git,
    file,
    path,
  } = h
  assert.equal((await read()).reason, 'unavailable')
  assert.deepEqual(h.calls, [])
  const commit = await record()
  service.recover()
  const snapshot = structuredClone(flow())
  const refs = privateGit('show-ref')
  const calls = h.calls
  assert.equal(
    (await observeWorker(root, git, [randomUUID(), ...ids.slice(1)], () => port)).reason,
    'unavailable',
  )
  assert.deepEqual(calls, [])
  const reports = await Promise.all([read(), read()])
  assert.equal(reports.filter((r) => r.reason === 'evidence_verified').length, 1)
  assert.equal(reports.filter((r) => r.reason === 'state_busy').length, 1)
  assert.deepEqual(calls, ['list', 'show'])
  service.recover()
  assert.deepEqual(await read(), {
    status: 'paused',
    reason: 'evidence_verified',
    attempt: h.a.id,
    commit,
  })
  const row = rows.pop()
  assert.ok(row)
  assert.equal((await read()).reason, 'turn_unconfirmed')
  rows.push(row, row)
  assert.equal((await read()).reason, 'turn_unconfirmed')
  rows.pop()
  detail.thread.status = 'running'
  assert.equal((await read()).reason, 'turn_pending')
  detail.thread.status = 'completed'
  const reply = detail.messages[0]
  assert.ok(reply)
  reply.text = 'No result'
  assert.equal((await read()).reason, 'turn_unconfirmed')
  reply.text = 'DONE'
  detail.thread.latestRunId = 'other'
  assert.equal((await read()).reason, 'turn_unconfirmed')
  detail.thread.latestRunId = 'one'
  writeFileSync(file + '.receipt', '{}')
  assert.equal((await read()).reason, 'turn_unconfirmed')
  rmSync(file + '.receipt')
  const suite = join(path, 'index.test.mjs')
  const original = readFileSync(suite, 'utf8')
  const edited = original.replace("'toy'", "'joy'")
  assert.notEqual(edited, original)
  assert.equal(Buffer.byteLength(original), Buffer.byteLength(edited))
  writeFileSync(suite, edited)
  assert.equal((await read()).reason, 'work_unconfirmed')
  writeFileSync(join(path, 'index.test.mjs'), '// newer local draft')
  assert.equal((await read()).reason, 'work_unconfirmed')
  assert.equal(readFileSync(join(path, 'index.test.mjs'), 'utf8'), '// newer local draft')
  assert.equal(privateGit('show-ref'), refs)
  assert.deepEqual(flow(), snapshot)
  invariant()
})

test('completion without an existing attempt commit does not create one, even across a restart', async (t) => {
  const h = await heldWorker(t)
  h.hold()
  const refs = h.privateGit('show-ref')
  assert.equal((await h.read()).reason, 'no_attempt_commit')
  h.service.recover()
  writeFileSync(join(h.path, 'index.test.mjs'), '// unfinished draft')
  assert.equal((await h.read()).reason, 'no_attempt_commit')
  assert.equal(h.privateGit('show-ref'), refs)
  rmSync(h.file + '.intent')
  const count = h.calls.length
  assert.equal((await h.read()).reason, 'turn_unconfirmed')
  assert.equal(count, h.calls.length)
  h.invariant()
})

function inventoryHashes(root: string) {
  return readdirSync(root, { recursive: true, encoding: 'utf8' })
    .sort()
    .map((name) => {
      const file = join(root, name)
      const stat = lstatSync(file)
      if (stat.isDirectory()) return [name, 'directory']
      assert.ok(stat.isFile())
      return [name, createHash('sha256').update(readFileSync(file)).digest('hex')]
    })
}

for (const committed of [false, true])
  test(
    'observer CLI preserves the stopped inventory with ' +
      (committed ? 'a verified commit' : 'no commit'),
    async (t) => {
      if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
      const h = await heldWorker(t)
      const commit = committed ? await h.record() : undefined
      h.hold()
      h.invariant()
      await h.stopStore()
      for (const suffix of ['-wal', '-shm'])
        assert.equal(existsSync(join(h.root, 'state.sqlite' + suffix)), false)
      const before = inventoryHashes(h.root)
      const base = resolve(h.root, '../..')
      const source = fileURLToPath(new URL('../../../../', import.meta.url))
      for (const item of ['apps/local/dist', 'apps/local/package.json', 'scripts/t3-private.py'])
        cpSync(join(source, item), join(base, item), { recursive: true })
      symlinkSync(
        join(source, 'apps/local/node_modules'),
        join(base, 'apps/local/node_modules'),
        'dir',
      )
      const bundle = join(base, 'bundle')
      mkdirSync(bundle)
      const binary = join(bundle, 't3')
      writeFileSync(join(bundle, 'response.json'), JSON.stringify([h.rows, h.detail]))
      writeFileSync(
        binary,
        `#!/usr/bin/python3
import json, os, sys, socket, time
from pathlib import Path
assert not Path('/broker').exists() and not Path('/control').exists()
assert not Path('/runtime/codex').exists() and not os.getenv('FORGECRADE_CODEX_AUTH')
args=sys.argv[1:]
if args==['--version']:
 print('t3 v0.1.16')
 sys.exit(0)
runtime=Path(os.environ['FORGECRADE_T3_HOME'])
assert not os.access(runtime/'worktrees/repo/toy/index.test.mjs', os.W_OK)
assert not os.access('.git',os.W_OK)
rows,detail=json.loads(Path('/opt/t3/response.json').read_text())
marker=runtime/'observer.tmp'
if args[0]=='--mode=desktop':
 assert '--auto-bootstrap-project-from-cwd' not in args
 marker.write_text('overlay')
 with socket.socket() as sock:
  sock.bind(('127.0.0.1',38241))
  sock.listen()
  time.sleep(20)
elif args[:2]==['thread','list']:
 assert marker.read_text()=='overlay'
 assert args[2:5]==['--project',os.getcwd(),'--json']
 print(json.dumps(rows))
elif args[:3]==['thread','show','thread']:
 assert args[3:6]==['--messages','8','--json']
 print(json.dumps(detail))
else:
 sys.exit(2)
`,
        { mode: 0o700 },
      )
      for (let n = 0; n < 2; n++) {
        const result = spawnSync(
          process.execPath,
          ['apps/local/dist/cli.js', 'observe-worker', ...h.ids],
          {
            cwd: base,
            env: { ...env, FORGECRADE_T3_BINARY: binary, FORGECRADE_PROJECT_ROOT: h.root },
            encoding: 'utf8',
            timeout: 45000,
            stdio: ['ignore', 'pipe', 'pipe'],
          },
        )
        assert.equal(result.status, committed ? 0 : 2)
        assert.deepEqual(
          JSON.parse(result.stdout),
          committed
            ? { status: 'paused', reason: 'evidence_verified', attempt: h.a.id, commit }
            : { status: 'paused', reason: 'no_attempt_commit' },
        )
        assert.deepEqual(inventoryHashes(h.root), before)
      }
    },
  )

test('observer preserves committed WAL frames and declines a busy or changing source', async (t) => {
  const h = await heldWorker(t)
  await h.record()
  h.hold()
  textRepository(h.root, 'NewFixture')
  const wal = join(h.root, 'state.sqlite-wal')
  assert.ok(lstatSync(wal).size > 32)
  const before = inventoryHashes(h.root)
  const lock = acquireDirectory(h.root, undefined, true)
  try {
    assert.equal((await h.read()).reason, 'state_busy')
    assert.deepEqual(h.calls, [])
  } finally {
    closeSync(lock)
  }
  assert.equal((await h.read()).reason, 'evidence_verified')
  assert.deepEqual(inventoryHashes(h.root), before)
  const reader = h.port.cli
  h.port.cli = async (...args) => {
    if (args[0][1] === 'show') {
      h.store.projects.register(h.git.scope, h.git.identify('NewFixture').identity, {
        key: randomUUID(),
        root: h.git.scope,
        name: 'NewFixture',
      })
    }
    return reader(...args)
  }
  assert.equal((await h.read()).reason, 'snapshot_unavailable')
  h.invariant()
})

test('a base change after a verified test finding prevents a correction reservation', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { store, git, launch, sample, flow, run } = await setup(t, 1)
  const record = WorkGit.prototype.record
  t.mock.method(
    WorkGit.prototype,
    'record',
    function (this: WorkGit, path: string, a: Parameters<typeof record>[1]) {
      if (a.task === 'examples') {
        const file = join(path, 'index.test.mjs')
        writeFileSync(file, readFileSync(file, 'utf8').replace('"  ALBA  BLU "', '"  Alba  BLU "'))
      }
      return record.call(this, path, a)
    },
  )
  const worker = new Workflows(
    store.projects,
    git,
    new AbortController().signal,
    false,
    undefined,
    async (job) => {
      const outcome = await performWork(job)
      if (outcome.verdict === 'test_fault')
        sample.git(
          '-c',
          'user.name=Fixture',
          '-c',
          'user.email=fixture@example.invalid',
          'commit',
          '--allow-empty',
          '-qm',
          'New draft',
        )
      return outcome
    },
  )
  store.projects.command(git.scope, launch, () => worker.guard(launch))
  worker.start(launch)
  await worker.wait()
  assert.equal(flow()?.status, 'paused')
  assert.equal(flow()?.attempts.at(-1)?.outcome?.verdict, 'test_fault')
  assert.equal(flow()?.attempts.length, 3)
  assert.equal(flow()?.gate, undefined)
  assert.equal(sample.git('for-each-ref', workRef(run)), '')
})
