import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdirSync, existsSync, mkdtempSync, renameSync, rmSync, symlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { setTimeout as delay } from 'node:timers/promises'
import { Planner } from '../plan.js'
import { test, type TestContext } from 'node:test'
import { IntakeCommand } from '@forgecrade/contracts'
import { durable, InvoiceRepository, LocalProjects } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Projects } from '../projects.js'
import { repository, namespacesAvailable } from './project-fixture.js'

class Counting extends LocalProjects {
  calls = 0
  onStart = () => {}
  override async check() {
    this.calls++
    this.onStart()
    return { exit: 0, durationMs: 2, outcome: 'passed' } as const
  }
}
async function setup(t: TestContext, clock = () => Date.now()) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-intake-'))
  const one = repository(root, 'one')
  const two = repository(root, 'two')
  const store = new Store(join(root, 'state.sqlite'), clock)
  const git = new Counting(root, root)
  const signal = new AbortController().signal
  const service = new Projects(store.projects, git, signal)
  t.after(async () => {
    await service.wait()
    store.close()
    rmSync(root, { recursive: true, force: true })
  })
  const registration = { name: 'one', key: randomUUID(), root: git.scope }
  const a = (await service.register(registration)).id
  const b = (await service.register({ ...registration, key: randomUUID(), name: 'two' })).id
  const scope = (project = a) => ({
    project,
    key: randomUUID(),
    version: store.projects.read(git.scope, project).state.version,
  })
  const configure = (profile: 'test' | 'build') =>
    service.command(a, { ...scope(), action: 'configure', profile })
  const start = () =>
    ({
      ...scope(),
      action: 'start',
      branch: 'main',
      sha: one.sha,
      profile: store.projects.read(git.scope, a).state.profile,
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
test('registry pins root and checkout, rejects duplicate names and never discovers siblings', async (t) => {
  const { a, b, store, service, git, root, one, two, signal, registration } = await setup(t)
  assert.equal((await service.register(registration)).id, a)
  await assert.rejects(() => service.register({ ...registration, key: randomUUID() }))
  await assert.rejects(() => service.register({ ...registration, name: 'two' }))
  const other = new Projects(store.projects, new LocalProjects(two.repo, root), signal)
  assert.deepEqual(other.list().projects, [])
  await assert.rejects(() => other.read(a))
  await assert.rejects(() => other.register(registration))
  symlinkSync(one.repo, join(root, 'alias'))
  assert.throws(() => git.identify('alias'))
  renameSync(one.repo, join(root, 'old'))
  repository(root, 'one')
  await assert.rejects(() => service.read(a))
  assert.equal((await service.read(b)).name, 'two')
})
test('intake keeps original, resolves blockers in order and authorizes one exact check', async (t) => {
  const { a, b, service, git, one, two, scope, configure, start, authorize } = await setup(t)
  await configure('test')
  const cmd = { ...start(), criteria: '', question: 'Quale lingua?' }
  const run = cmd.key
  assert.equal((await service.command(a, cmd)).runs[0]?.status, 'needs_input')
  await assert.rejects(() => service.command(a, authorize(run)))
  await assert.rejects(() => service.command(a, { ...cmd, request: 'Diversa' }))
  const clarify = { ...scope(), action: 'clarify', run, answer: '  Niente spazi.  ' } as const
  await assert.rejects(() => service.command(b, { ...clarify, ...scope(b) }))
  assert.equal((await service.command(a, clarify)).runs[0]?.pending, cmd.question)
  assert.equal((await service.command(a, clarify)).runs[0]?.answers.length, 1)
  const ready = await service.command(a, { ...clarify, ...scope(), answer: 'Italiano' })
  assert.equal(ready.runs[0]?.request, cmd.request)
  assert.equal(ready.runs[0]?.criteria, '')
  assert.equal(ready.runs[0]?.answers[0]?.answer, clarify.answer)
  const allow = authorize(run)
  await assert.rejects(() => service.command(b, allow))
  await assert.rejects(() => service.command(b, { ...allow, ...scope(b) }))
  await assert.rejects(() => service.command(a, { ...allow, profile: 'build' }))
  await assert.rejects(() => service.command(a, { ...allow, sha: two.sha }))
  await assert.rejects(() => service.command(a, { ...allow, version: allow.version - 1 }))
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
  await assert.rejects(() => service.command(a, stale))
  assert.equal((await service.command(a, allow)).runs[0]?.status, 'checking')

  await service.wait()
  const finished = await service.command(a, allow)
  assert.equal(finished.runs[0]?.sha, one.sha)
  assert.equal(finished.runs[0]?.status, 'passed')
  assert.equal(git.calls, 1)
  assert.equal((await service.read(b)).audit.length, 1)
  await assert.rejects(() => service.command(a, authorize(run)))
  assert.equal(IntakeCommand.safeParse({ ...allow, command: 'other' }).success, false)
})
test('reset revokes only pending runs, restart closes a reservation without dispatch', async (t) => {
  const { a, b, service, store, signal, git, scope, configure, start, authorize } = await setup(t)
  await configure('test')
  const old = start()
  await service.command(a, old)
  const untouched = await service.read(b)
  await service.command(a, { ...scope(), action: 'reset' })
  await configure('test')
  await assert.rejects(() => service.command(a, authorize(old.key)))
  const next = start()
  await service.command(a, next)
  const reservation = authorize(next.key)
  store.projects.command(git.scope, reservation, () => {})
  await assert.rejects(service.command(a, { ...scope(), action: 'reset' }))
  const reopened = new Projects(store.projects, git, signal)
  reopened.recover()
  reopened.recover()
  const view = await reopened.command(a, reservation)
  assert.deepEqual(
    view.runs.map((r) => r.status),
    ['interrupted', 'superseded'],
  )
  assert.equal(view.audit.filter((e) => e.kind === 'result').length, 1)
  assert.equal(git.calls, 0)
  assert.deepEqual(await reopened.read(b), untouched)
})
test('build runs only committed files with disposable output', async (t) => {
  if (!namespacesAvailable()) return t.skip('Requires local Bubblewrap namespaces')
  const { a, store, root, one, signal, scope, configure, start } = await setup(t)
  const service = new Projects(store.projects, new LocalProjects(root, root), signal)
  const before = one.snapshot()
  await configure('build')
  const cmd = start()
  await service.command(a, cmd)
  await service.command(a, {
    ...scope(),
    action: 'authorize',
    profile: 'build',
    sha: one.sha,
    run: cmd.key,
  })
  await service.wait()
  assert.equal((await service.read(a)).runs[0]?.result?.exit, 0)
  assert.deepEqual(one.snapshot(), before)
})

test('loopback API binds project/session and returns only the selected journal', async (t) => {
  const { a, b, store, service, start, git } = await setup(t)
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
    assert.equal((await service.read(b)).version, 1)
    assert.equal(git.calls, 0)
  } finally {
    await app.close()
  }
})

for (const restart of [false, true]) {
  test(
    'busy SQLite stores the actual result once ' + (restart ? 'after restart' : 'after release'),
    async (t) => {
      const { a, store, git, configure, start, authorize, service, scope } = await setup(t)
      const controller = new AbortController()
      const owner = new Projects(store.projects, git, controller.signal)
      await configure('test')
      const cmd = start()
      await service.command(a, cmd)
      const allow = authorize(cmd.key)
      const path = store.projects.databasePath
      const writer = new DatabaseSync(path)
      git.onStart = () => writer.exec('BEGIN IMMEDIATE')
      try {
        await owner.command(a, allow)
        await delay(80)
        assert.equal(git.calls, 1)
        assert.equal((await owner.read(a)).runs[0]?.status, 'checking')
        assert.ok(existsSync(path + '.check-' + allow.key + '.json'))
        assert.equal((await owner.command(a, allow)).runs[0]?.status, 'checking')
        if (restart) {
          controller.abort()
          await owner.wait()
          assert.throws(() => service.recover(), /locked/)
        }
      } finally {
        writer.close()
      }
      await owner.wait()
      if (restart) {
        const reopened = new Store(path)
        try {
          new Projects(reopened.projects, git, new AbortController().signal).recover()
        } finally {
          reopened.close()
        }
      }
      service.recover()
      const done = await service.command(a, allow)
      assert.equal(git.calls, 1)
      assert.deepEqual(done.runs[0]?.result, { exit: 0, durationMs: 2, outcome: 'passed' })
      assert.equal(done.audit.filter((item) => item.kind === 'authorize').length, 1)
      assert.equal(done.audit.filter((item) => item.kind === 'result').length, 1)
      assert.equal(existsSync(path + '.check-' + allow.key + '.json'), false)
      store.projects.finish(git.scope, a, cmd.key, allow.key, {
        exit: 0,
        durationMs: 2,
        outcome: 'passed',
      })
      assert.equal(scope().version, done.version)
      assert.throws(() =>
        store.projects.finish(git.scope, a, cmd.key, allow.key, {
          exit: 1,
          durationMs: 2,
          outcome: 'failed',
        }),
      )
    },
  )
}

test('slow Git batch allows an Invoice lease renewal outside the writer transaction', async (t) => {
  let now = 1000
  const { root, store, a, signal, start } = await setup(t, () => now)
  const invoice = join(root, 'invoice')
  mkdirSync(invoice)
  const cmd = start()
  let renewed = false
  class Slow extends LocalProjects {
    protected override async git(
      repo: string,
      deadline: AbortSignal,
      args: string[],
      input?: string,
    ) {
      if (input) {
        now += 4100
        await delay(300, undefined, { signal: deadline })
        renewed = store.plans.events().some((event) => event.kind === 'heartbeat')
        now += 4100
      }
      return super.git(repo, deadline, args, input)
    }
  }
  const projects = new Projects(store.projects, new Slow(root, root), signal)
  class Concurrent extends InvoiceRepository {
    override async compute(...args: Parameters<InvoiceRepository['compute']>) {
      const value = await super.compute(...args)
      if (args[1].task === 'net') await projects.command(a, cmd)
      return value
    }
  }
  const plan = await new Planner(store.plans, new Concurrent(invoice)).run()
  assert.equal(renewed, true)
  assert.equal(plan.status, 'awaiting_approval')
})

for (const change of ['profile', 'directory']) {
  test('revalidates ' + change + ' after reading inputs before reservation', async (t) => {
    const { root, store, signal, one, a, configure, start, authorize, service, scope, git } =
      await setup(t)
    await configure('test')
    const cmd = start()
    await service.command(a, cmd)
    const allow = authorize(cmd.key)
    class Pending extends Counting {
      override async inputs(...args: Parameters<LocalProjects['inputs']>) {
        const files = await super.inputs(...args)
        if (change === 'profile') await service.command(a, { ...scope(), action: 'reset' })
        else renameSync(one.repo, join(root, 'away'))
        return files
      }
    }
    const pending = new Pending(root, root)
    await assert.rejects(new Projects(store.projects, pending, signal).command(a, allow))
    assert.equal(pending.calls, 0)
    assert.equal(
      store.projects.read(git.scope, a).state.audit.some((e) => e.kind === 'authorize'),
      false,
    )
  })
}

test('backup replays each project and rejects an inconsistent event sequence', async (t) => {
  const { store, a, start, service } = await setup(t)
  const cmd = start()
  await service.command(a, cmd)
  const backup = store.backup()
  try {
    assert.equal(backup.restore().version, 5)
  } finally {
    backup.dispose()
  }
  const db = new DatabaseSync(store.projects.databasePath)
  try {
    const key = randomUUID()
    const event = { ...cmd, key, version: 2 }
    db.prepare('INSERT INTO project_events(project,version,at,key,body) VALUES(?,?,?,?,?)').run(
      a,
      4,
      Date.now(),
      key,
      JSON.stringify(event),
    )
    assert.throws(() => store.backup(), /Stale intake/)
  } finally {
    db.close()
  }
})

test('runner startup failure is distinct from a nonzero test exit', async (t) => {
  const { root, store, signal, a, service, configure, start, authorize } = await setup(t)
  await configure('test')
  for (const started of [false, true]) {
    class Controlled extends LocalProjects {
      protected override readonly run = async () => ({ status: 1, stdout: '', started })
    }
    const projects = new Projects(store.projects, new Controlled(root, root), signal)
    const cmd = start()
    await service.command(a, cmd)
    await projects.command(a, authorize(cmd.key))
    await projects.wait()
    const run = (await projects.read(a)).runs[0]
    assert.equal(run?.status, started ? 'failed' : 'unavailable')
    assert.equal(run?.result?.exit, started ? 1 : -1)
  }
})

test('branch change during stack detection invalidates the displayed base', async (t) => {
  const { root, store, signal, one, a, start } = await setup(t)
  class Changed extends LocalProjects {
    override async branches(repo: string, deadline: AbortSignal) {
      const original = await super.branches(repo, deadline)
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
      return original
    }
  }
  const git = new Changed(root, root)
  await assert.rejects(
    new Projects(store.projects, git, signal).command(a, start()),
    /Branch changed/,
  )
  assert.equal(store.projects.read(git.scope, a).state.runs.length, 0)
})

for (const outcome of ['passed', 'failed'] as const) {
  for (const durationMs of [5000, 5001]) {
    test(
      'five-second budget · ' + outcome + ' receipt and journal at ' + durationMs + ' ms',
      async (t) => {
        const { store, service, git, a, configure, start, authorize } = await setup(t)
        await configure('test')
        const cmd = start()
        await service.command(a, cmd)
        const allow = authorize(cmd.key)
        const pending = store.projects.command(git.scope, allow, () => {})
        assert.ok(pending)
        const result = { outcome, exit: outcome === 'passed' ? 0 : 1, durationMs }
        const event = {
          action: 'result',
          project: a,
          run: cmd.key,
          authorization: allow.key,
          result,
        }
        const path = store.projects.databasePath + '.check-' + allow.key + '.json'
        durable(path, { ...event, root: git.scope, sha: cmd.sha })
        if (durationMs === 5000) {
          service.recover()
          service.recover()
          assert.equal(existsSync(path), false)
          const view = await service.command(a, allow)
          assert.deepEqual(view.runs[0]?.result, result)
          assert.equal(view.audit.filter((e) => e.kind === 'result').length, 1)
          const backup = store.backup()
          try {
            assert.equal(backup.restore().version, 5)
          } finally {
            backup.dispose()
          }
        } else {
          assert.throws(() => service.recover(), /Stale intake/)
          assert.equal(existsSync(path), true)
          assert.equal((await service.read(a)).runs[0]?.status, 'checking')
          const db = new DatabaseSync(store.projects.databasePath)
          try {
            db.prepare(
              'INSERT INTO project_events(project,version,at,key,body) VALUES(?,?,?,NULL,?)',
            ).run(a, pending.version + 1, Date.now(), JSON.stringify(event))
          } finally {
            db.close()
          }
          assert.throws(() => store.projects.read(git.scope, a), /Stale intake/)
          assert.throws(() => store.backup(), /Stale intake/)
        }
        assert.equal(git.calls, 0)
      },
    )
  }
}

test('completion just outside the deadline is persisted and replayed as interrupted', async (t) => {
  const { root, store, signal, a, service, configure, start, authorize } = await setup(t)
  await configure('test')
  const cmd = start()
  await service.command(a, cmd)
  const allow = authorize(cmd.key)
  let now = 0
  class Late extends LocalProjects {
    protected override readonly run = async () => {
      now += 5000.01
      return { started: true, status: 0, stdout: '' }
    }
  }
  const projects = new Projects(store.projects, new Late(root, root), signal)
  const clock = t.mock.method(performance, 'now', () => now)
  try {
    await projects.command(a, allow)
    await projects.wait()
  } finally {
    clock.mock.restore()
  }
  service.recover()
  const view = await service.command(a, allow)
  assert.deepEqual(view.runs[0]?.result, { outcome: 'interrupted', durationMs: 5001, exit: -1 })
  const backup = store.backup()
  try {
    assert.equal(backup.restore().version, 5)
  } finally {
    backup.dispose()
  }
})
