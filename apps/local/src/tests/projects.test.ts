import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, renameSync, rmSync, symlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { IntakeCommand } from '@forgecrade/contracts'
import { LocalProjects } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Projects } from '../projects.js'
import { repository, namespacesAvailable } from './project-fixture.js'

class Counting extends LocalProjects {
  calls = 0
  override async check() {
    this.calls++
    return { exit: 0, durationMs: 2, outcome: 'passed' } as const
  }
}
function setup(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-intake-'))
  const one = repository(root, 'one')
  const two = repository(root, 'two')
  const store = new Store(join(root, 'state.sqlite'))
  const git = new Counting(root, root)
  const signal = new AbortController().signal
  const service = new Projects(store.projects, git, signal)
  t.after(async () => {
    await service.wait()
    store.close()
    rmSync(root, { recursive: true, force: true })
  })
  const registration = { name: 'one', key: randomUUID(), root: git.scope }
  const a = service.register(registration).id
  const b = service.register({ ...registration, key: randomUUID(), name: 'two' }).id
  const scope = (project = a) => ({
    project,
    key: randomUUID(),
    version: service.read(project).version,
  })
  const configure = (profile: 'test' | 'build') =>
    service.command(a, { ...scope(), action: 'configure', profile })
  const start = () =>
    ({
      ...scope(),
      action: 'start',
      branch: 'main',
      sha: one.sha,
      profile: service.read(a).profile,
      request: '  Togli gli spazi.\n',
      criteria: 'Stringa senza spazi esterni',
      priority: 'low',
      seconds: 5,
      question: '',
    }) as const
  const authorize = (run: string) =>
    ({ ...scope(), action: 'authorize', run, sha: one.sha, profile: 'test' }) as const
  return {
    a,
    b,
    store,
    service,
    git,
    root,
    one,
    two,
    signal,
    scope,
    registration,
    configure,
    start,
    authorize,
  }
}
test('registry pins root and checkout, rejects duplicate names and never discovers siblings', (t) => {
  const { a, b, store, service, git, root, one, two, signal, registration } = setup(t)
  assert.equal(service.register(registration).id, a)
  assert.throws(() => service.register({ ...registration, key: randomUUID() }))
  assert.throws(() => service.register({ ...registration, name: 'two' }))
  const other = new Projects(store.projects, new LocalProjects(two.repo, root), signal)
  assert.deepEqual(other.list().projects, [])
  assert.throws(() => other.read(a))
  assert.throws(() => other.register(registration))
  symlinkSync(one.repo, join(root, 'alias'))
  assert.throws(() => git.inspect('alias'))
  renameSync(one.repo, join(root, 'old'))
  repository(root, 'one')
  assert.throws(() => service.read(a))
  assert.equal(service.read(b).name, 'two')
})
test('intake keeps original, resolves blockers in order and authorizes one exact check', async (t) => {
  const { a, b, service, git, one, two, scope, configure, start, authorize } = setup(t)
  configure('test')
  const cmd = { ...start(), criteria: '', question: 'Quale lingua?' }
  const run = cmd.key
  assert.equal(service.command(a, cmd).runs[0]?.status, 'needs_input')
  assert.throws(() => service.command(a, authorize(run)))
  assert.throws(() => service.command(a, { ...cmd, request: 'Diversa' }))
  const clarify = { ...scope(), action: 'clarify', run, answer: '  Niente spazi.  ' } as const
  assert.throws(() => service.command(b, { ...clarify, ...scope(b) }))
  assert.equal(service.command(a, clarify).runs[0]?.pending, cmd.question)
  assert.equal(service.command(a, clarify).runs[0]?.answers.length, 1)
  const ready = service.command(a, { ...clarify, ...scope(), answer: 'Italiano' })
  assert.equal(ready.runs[0]?.request, cmd.request)
  assert.equal(ready.runs[0]?.criteria, '')
  assert.equal(ready.runs[0]?.answers[0]?.answer, clarify.answer)
  const allow = authorize(run)
  assert.throws(() => service.command(b, allow))
  assert.throws(() => service.command(b, { ...allow, ...scope(b) }))
  assert.throws(() => service.command(a, { ...allow, profile: 'build' }))
  assert.throws(() => service.command(a, { ...allow, sha: two.sha }))
  assert.throws(() => service.command(a, { ...allow, version: allow.version - 1 }))
  assert.equal(git.calls, 0)
  const stale = start()
  one.git(
    '-c',
    'user.name=Fixture',
    '-c',
    'user.email=fixture@example.invalid',
    'commit',
    '--allow-empty',
    '-qm',
    'next',
  )
  assert.throws(() => service.command(a, stale))
  assert.equal(service.command(a, allow).runs[0]?.status, 'checking')
  assert.throws(() => service.command(a, { ...scope(), action: 'reset' }))
  await service.wait()
  const finished = service.command(a, allow)
  assert.equal(finished.runs[0]?.sha, one.sha)
  assert.equal(finished.runs[0]?.status, 'passed')
  assert.equal(git.calls, 1)
  assert.equal(service.read(b).audit.length, 1)
  assert.throws(() => service.command(a, authorize(run)))
  assert.equal(IntakeCommand.safeParse({ ...allow, command: 'other' }).success, false)
})
test('reset revokes only pending runs, restart closes a reservation without dispatch', (t) => {
  const { a, b, service, store, signal, git, scope, configure, start, authorize } = setup(t)
  configure('test')
  const old = start()
  service.command(a, old)
  const untouched = service.read(b)
  service.command(a, { ...scope(), action: 'reset' })
  configure('test')
  assert.throws(() => service.command(a, authorize(old.key)))
  const next = start()
  service.command(a, next)
  const reservation = authorize(next.key)
  store.projects.command(git.scope, reservation, () => {})
  const reopened = new Projects(store.projects, git, signal)
  reopened.recover()
  reopened.recover()
  const view = reopened.command(a, reservation)
  assert.deepEqual(
    view.runs.map((r) => r.status),
    ['interrupted', 'superseded'],
  )
  assert.equal(view.audit.filter((e) => e.kind === 'result').length, 1)
  assert.equal(git.calls, 0)
  assert.deepEqual(reopened.read(b), untouched)
})
test('build runs only committed files with disposable output', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires local Bubblewrap namespaces')
  const { a, store, root, one, signal, scope, configure, start } = setup(t)
  const service = new Projects(store.projects, new LocalProjects(root, root), signal)
  const before = one.snapshot()
  configure('build')
  const cmd = start()
  service.command(a, cmd)
  service.command(a, {
    ...scope(),
    action: 'authorize',
    profile: 'build',
    sha: one.sha,
    run: cmd.key,
  })
  await service.wait()
  assert.equal(service.read(a).runs[0]?.result?.exit, 0)
  assert.deepEqual(one.snapshot(), before)
})

test('loopback API binds project/session and returns only the selected journal', async (t) => {
  const { a, b, store, service, start, git } = setup(t)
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
    const payload = { ...start(), request: 'Testo riservato al primo progetto. '.repeat(60) }
    const post = { method: 'POST' as const, url: path + '/' + a, headers, payload }
    assert.equal((await app.inject({ url: path, headers: { host } })).statusCode, 401)
    assert.equal(
      (await app.inject({ ...post, headers: { ...headers, 'x-forgecrade': 'invoice-v1' } }))
        .statusCode,
      403,
    )
    assert.equal((await app.inject({ ...post, url: path + '/' + b })).statusCode, 409)
    assert.equal(
      (await app.inject({ ...post, payload: { ...payload, seconds: 20 } })).statusCode,
      400,
    )
    const response = await app.inject(post)
    assert.equal(response.statusCode, 200)
    assert.equal(response.json().runs[0].request, payload.request)
    for (const url of [path, path + '/' + b]) {
      const other = await app.inject({ url, headers: { host, cookie } })
      assert.equal(other.statusCode, 200)
      assert.ok(!other.body.includes(payload.request) && !other.body.includes(git.root))
    }
    assert.equal(service.read(b).version, 1)
    assert.equal(git.calls, 0)
  } finally {
    await app.close()
  }
})
