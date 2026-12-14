import { test, type TestContext } from 'node:test'
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { briefs, workRef, IntakeCommand } from '@forgecrade/contracts'
import { validateWork } from '@forgecrade/domain'
import { Store } from '@forgecrade/store'
import { LocalProjects } from '@forgecrade/runtime'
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
  const brief = briefs[which]
  assert.ok(brief)
  const run = randomUUID()
  const start = {
    ...scoped(),
    key: run,
    action: 'start',
    profile: 'test',
    request: brief.request,
    criteria: brief.criterion,
    sha,
    branch: 'main',
    priority: 'normal',
    seconds: 5,
    question: '',
  } as const
  const ready = (await service.command(project, start)).runs[0]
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
  return { root, project, store, sample, git, service, sha, run, ready, launch, scoped, flow }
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
    assert.throws(() => validateWork(ready, copy))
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
