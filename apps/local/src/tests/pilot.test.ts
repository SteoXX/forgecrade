import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { cpSync, existsSync, mkdtempSync, renameSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { pilotRequests, workFiles, workRef } from '@forgecrade/contracts'
import { InvoiceRepository, ToyPeer, ToyRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { restore, snapshot } from '../archive.js'
import { dashboard } from '../dashboard.js'
import { initializePilot, pilotLocal, pilotReport, PilotProjects } from '../pilot.js'
import { pilotBase, pilotBranch } from '../pilot-base.js'
import { createServer } from '../server.js'
import { project as demo } from '../service.js'
import { TaskService } from '../task.js'
import { WorkGit } from '../work-git.js'
import { workerGit } from '../work-provider.js'
import { namespacesAvailable } from './project-fixture.js'
import { seedText } from './release-fixture.js'

async function setup(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-pilot-'))
  const state = join(root, 'state')
  t.after(() => rmSync(root, { recursive: true, force: true }))
  initializePilot(state)
  assert.throws(() => initializePilot(state))
  const local = pilotLocal(state, root)
  const repo = join(local.root, 'Pilot')
  const sample = seedText(repo, true)
  const store = new Store(join(state, 'state.sqlite'))
  const open = () => new PilotProjects(store.projects, local, new AbortController().signal)
  const service = open()
  t.after(async () => {
    await service.wait()
    store.close()
  })
  const register = { name: 'Pilot', key: randomUUID(), root: local.scope }
  const { id: project } = await service.register(register)
  const current = () => store.projects.read(local.scope, project).state
  const scope = () => ({ project, version: current().version, key: randomUUID() })
  await service.command(project, { ...scope(), action: 'configure', profile: 'test' })
  const start = () =>
    ({
      ...scope(),
      action: 'start',
      branch: pilotBranch,
      sha: pilotBase,
      profile: 'test',
      request: 'Synthetic request 481',
      criteria: 'Sample criterion 364',
      question: '',
      priority: 'normal',
      seconds: 5,
    }) as const
  return { root, state, local, repo, sample, store, service, project, current, scope, start, open }
}

test('pilot requires the original project and a complete initialization before registration', (t) => {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-pilot-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const state = join(root, 'state')
  initializePilot(state)
  const local = pilotLocal(state, root)
  const marker = join(state, 'pilot.id')
  renameSync(marker, join(root, 'marker'))
  assert.throws(() => pilotLocal(state, root))
  renameSync(join(root, 'marker'), marker)
  const repo = join(local.root, 'Pilot')
  renameSync(repo, join(root, 'original'))
  cpSync(join(root, 'original'), repo, { recursive: true })
  assert.throws(() => local.identify('Pilot'))
  assert.throws(() => pilotLocal(state, root))
})

test('pilot binds the source, persists its request budget and emits only controlled audit fields', async (t) => {
  const { service, local, project, start, scope, current, open, state, sample, root } =
    await setup(t)
  const before = sample.snapshot()
  await assert.rejects(service.register({ key: randomUUID(), root: local.scope, name: 'Other' }))
  await assert.rejects(
    service.command(project, { ...scope(), action: 'configure', profile: 'build' }),
  )
  await assert.rejects(service.command(project, { ...start(), branch: 'other' }))
  await assert.rejects(service.command(project, { ...start(), sha: '1'.repeat(40) }))
  for (let n = 0; n < pilotRequests - 1; n++) await service.command(project, start())
  const one = start(),
    two = start()
  const results = await Promise.allSettled([
    service.command(project, one),
    service.command(project, two),
  ])
  assert.equal(results.filter((r) => r.status === 'fulfilled').length, 1)
  const last = results[0]?.status === 'fulfilled' ? one : two
  const next = open()
  next.recover()
  await next.command(project, last)
  await assert.rejects(next.command(project, start()))
  await next.command(project, { ...scope(), action: 'reset' })
  await assert.rejects(next.command(project, { ...start(), profile: 'intake' }))
  assert.equal(current().runs.length, pilotRequests)
  const report = pilotReport(state, local)
  assert.equal(report.remaining, 0)
  assert.equal(report.limits.standaloneChecks, 1)
  assert.ok(report.runs.every((r) => !r.attempts.length && r.audit[0]?.event === 'start'))
  const text = JSON.stringify(report)
  for (const field of [root, project, one.request, one.criteria, local.scope, 'pilot.id'])
    assert.ok(!text.includes(field))
  assert.equal(sample.snapshot(), before)
  assert.equal(sample.git('for-each-ref', 'refs/forgecrade'), '')
})

test('the only pilot project can reserve just one standalone check', async (t) => {
  const { service, project, start, scope, state, local } = await setup(t)
  const first = start()
  await service.command(project, first)
  const second = start()
  await service.command(project, second)
  const allow = (run: string) =>
    ({ ...scope(), action: 'authorize', profile: 'test', sha: pilotBase, run }) as const
  let release = () => {}
  const barrier = new Promise<void>((done) => {
    release = done
  })
  const runner = t.mock.method(local, 'check', async () => {
    await barrier
    return { exit: 0, outcome: 'passed', durationMs: 1 }
  })
  try {
    await service.command(project, allow(first.key))
    await assert.rejects(service.command(project, allow(second.key)))
    const report = pilotReport(state, local)
    assert.equal(report.limits.standaloneChecks, 1)
    assert.equal(report.runs.filter((r) => r.status === 'checking').length, 1)
    assert.equal(runner.mock.callCount(), 1)
  } finally {
    release()
    await service.wait()
  }
})

test('historical restore from Dashboard and CLI requires the original pilot identity', async (t) => {
  const { root, state, repo, service, sample } = await setup(t)
  const { digest } = snapshot(state)
  const before = sample.snapshot()
  const original = join(root, 'original')
  renameSync(repo, original)
  cpSync(original, repo, { recursive: true })
  assert.throws(() => pilotLocal(state, root))
  await assert.rejects(service.restore({ digest }))
  assert.equal(existsSync(join(state, 'restored')), false)
  renameSync(repo, join(root, 'copy'))
  renameSync(original, repo)
  assert.ok(pilotLocal(state, root))
  assert.equal((await service.restore({ digest })).digest, digest)
  assert.equal(sample.snapshot(), before)
})

test('worker adapter exposes only the assigned attempt and never a decision or delivery operation', async (t) => {
  const { state, repo, project, service, start, current, sample } = await setup(t)
  const req = start()
  await service.command(project, req)
  const run = current().runs[0]
  assert.ok(run)
  const git = new WorkGit(join(state, 'private'), repo, run)
  await git.init()
  for (const task of ['trim', 'examples', 'qa', 'review'] as const) {
    const attempt = { task, input: pilotBase, id: randomUUID(), parents: [pilotBase], number: 1 }
    const port = workerGit(git, attempt)
    assert.ok(Object.isFrozen(port))
    for (const action of ['command', 'approve', 'publish', 'confirm', 'combine', 'init'])
      assert.equal(action in port, false)
    assert.throws(() => port.checkout({ ...attempt, id: randomUUID() }))
    const path = await port.checkout(attempt)
    await port.inspect(path, attempt, pilotBase)
    assert.throws(() => port.inspect(path, { ...attempt, id: randomUUID() }, pilotBase))
    assert.throws(() => port.inspect(path, attempt, '1'.repeat(40)))
    assert.throws(() => port.inspect(repo, attempt, pilotBase))
    await assert.rejects(port.verifyBranch(path, attempt, pilotBranch))
    assert.equal('source' in port || 'repo' in port || 'catalog' in port, false)
    assert.equal(!!port.original, task === 'review')
    if (task === 'qa' || task === 'review') assert.equal(port.record, undefined)
    else {
      const record = port.record
      assert.ok(record)
      assert.throws(() => record(repo, { ...attempt, task: 'upper' }))
    }
  }
  assert.equal(sample.git('for-each-ref', 'refs/forgecrade'), '')
  assert.equal(
    sample.git('-C', git.repo, 'for-each-ref', '--format=%(refname)', 'refs/heads').trim(),
    'refs/heads/' + pilotBranch,
  )
})

test('pilot approval needs the operator session and exact reviewed SHA. Recovery never repeats a missing effect', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
  const { root, state, repo, local, store, service, project, start, scope, current, open, sample } =
    await setup(t)
  const original = sample.snapshot()
  const request = start(),
    run = request.key
  await service.command(project, request)
  const result = await service.command(project, {
    ...scope(),
    action: 'compose',
    run,
    sha: pilotBase,
    selection: { operations: ['trim'], files: [...workFiles], input: '  Abc ', expected: 'Abc' },
  })
  const plan = result.runs[0]?.proposal
  assert.ok(plan)
  const launch = { ...scope(), action: 'launch', run, sha: pilotBase, mode: 'local', plan } as const
  await assert.rejects(service.command(project, { ...launch, mode: 't3' }))
  await service.command(project, launch)
  await service.wait()
  const ready = current().runs[0]
  const flow = ready?.workflow
  const gate = flow?.gate
  assert.ok(ready && flow && gate)
  const decision = { ...scope(), action: 'decide', run, gate, choice: 'approve' } as const
  const git = new WorkGit(join(state, 'workflows', run), repo, ready)
  await assert.rejects(
    git.publish({ ...flow, status: 'approved' }, () => {}),
    /Missing approval/,
  )
  const toy = new ToyRepository(state)
  const task = new TaskService(store.journal, toy, new ToyPeer(toy))
  const app = createServer(
    (id) => store.project(id),
    demo,
    4317,
    undefined,
    dashboard(task, store.plans, new InvoiceRepository(state)),
    undefined,
    service,
    true,
  )
  try {
    const host = '127.0.0.1:4317',
      url = '/api/beta/projects/' + project
    const headers = {
      host,
      origin: 'http://' + host,
      'sec-fetch-site': 'same-origin',
      'content-type': 'application/json',
      'x-forgecrade': 'projects-v1',
    }
    assert.equal(
      (await app.inject({ method: 'POST', url, headers, payload: decision })).statusCode,
      401,
    )
    const page = await app.inject({
      url: '/beta',
      headers: { host, 'sec-fetch-mode': 'navigate', 'sec-fetch-dest': 'document' },
    })
    const cookie = String(page.headers['set-cookie']).split(';')[0]
    assert.ok(cookie)
    const operator = { ...headers, cookie }
    assert.equal(
      (
        await app.inject({
          method: 'POST',
          url: '/api/beta',
          headers: { ...operator, 'x-forgecrade': 'invoice-v1' },
          payload: {},
        })
      ).statusCode,
      404,
    )
    assert.equal(
      (
        await app.inject({
          method: 'POST',
          url,
          headers: operator,
          payload: { ...decision, gate: { ...gate, candidate: pilotBase } },
        })
      ).statusCode,
      409,
    )
    assert.equal(current().runs[0]?.workflow?.status, 'gate')
  } finally {
    await app.close()
  }
  // Stop after a valid operator decision is durable, before the coordinator effect.
  store.projects.command(local.scope, decision, () => {})
  const next = open()
  next.recover()
  await next.read(project)
  await next.command(project, decision)
  await next.wait()
  const report = pilotReport(state, local)
  assert.equal(report.runs[0]?.status, 'paused')
  assert.equal(report.runs[0]?.pendingDelivery, true)
  assert.equal(report.runs[0]?.recordedRef, undefined)
  assert.equal(report.runs[0]?.candidate, gate.candidate)
  assert.deepEqual(current().runs[0]?.workflow?.attempts, flow.attempts)
  assert.equal(sample.git('for-each-ref', workRef(run)), '')
  assert.equal(sample.git('-C', git.repo, 'rev-parse', gate.candidate).trim(), gate.candidate)
  const copy = snapshot(state)
  const drill = join(root, 'drill')
  cpSync(join(state, 'snapshots'), join(drill, 'snapshots'), {
    recursive: true,
    filter: (file) => !file.endsWith('.pack'),
  })
  assert.throws(() => restore(drill, copy.digest, local.scope))
  assert.equal(existsSync(join(drill, 'restored')), false)
  const restored = restore(state, copy.digest, local.scope)
  assert.equal(restored.unresolved, 1)
  const bare = join(state, 'restored', restored.folder, 'workflows', run, 'repo.git')
  assert.equal(sample.git('--git-dir=' + bare, 'for-each-ref', workRef(run)), '')
  assert.equal(sample.git('--git-dir=' + bare, 'rev-parse', gate.candidate).trim(), gate.candidate)
  assert.equal(sample.snapshot(), original)
})
