import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { Dashboard, taskScope } from '@forgecrade/contracts'
import { InvoiceRepository, ToyPeer, ToyRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { dashboard } from '../dashboard.js'
import { Planner } from '../plan.js'
import { createServer } from '../server.js'
import { project } from '../service.js'
import { TaskService } from '../task.js'

test('beta reads only projected evidence and binds a single decision to the live invoice', async (t) => {
  const root = mkdtempSync(join(tmpdir(), 'forge-board-'))
  let now = 1000
  const store = new Store(join(root, 'state.sqlite'), () => now)
  const toy = new ToyRepository(root)
  const task = new TaskService(store.journal, toy, new ToyPeer(toy))
  const path = join(root, 'invoice')
  mkdirSync(path)
  const git = new InvoiceRepository(path)
  const integration = t.mock.method(git, 'integrate')
  const planner = new Planner(store.plans, git)
  const board = dashboard(task, store.plans, git)
  const app = createServer((id) => store.project(id), project, 4317, task, board)
  t.after(async () => {
    await app.close()
    store.close()
    rmSync(root, { recursive: true })
  })
  const host = '127.0.0.1:4317'
  const url = '/api/beta'
  const session = async (path: string) => {
    const response = await app.inject({
      url: path,
      headers: { host, 'sec-fetch-mode': 'navigate', 'sec-fetch-dest': 'document' },
    })
    const cookie = response.cookies[0]
    assert.ok(cookie?.httpOnly)
    if (path === '/beta') assert.equal(cookie.path, url)
    return cookie.name + '=' + cookie.value
  }
  const cookie = await session('/beta')
  const headers = {
    host,
    cookie,
    origin: 'http://' + host,
    'sec-fetch-site': 'same-origin',
    'x-forgecrade': 'invoice-v1',
    'content-type': 'application/json',
  }
  const read = () => app.inject({ url, headers: { host, cookie } })
  const post = async (payload: object | string, extra = {}) => {
    const response = await app.inject({
      method: 'POST',
      url,
      headers: { ...headers, ...extra },
      payload,
    })
    assert.equal(integration.mock.callCount(), 0)
    assert.equal(git.target(), undefined)
    return response
  }
  assert.equal((await app.inject({ url: '/beta', headers: { host } })).statusCode, 403)
  assert.equal((await app.inject({ url, headers: { host } })).statusCode, 401)
  assert.equal((await app.inject({ url: url + '?extra=1', headers })).statusCode, 400)
  const empty = Dashboard.parse((await read()).json())
  assert.equal(empty.plan, null)
  assert.deepEqual(empty.task.events, [])
  git.provision()
  const start = { action: 'start', project: 'invoice-toy', run: randomUUID(), key: randomUUID() }
  assert.equal((await post({ action: 'start' })).statusCode, 400)
  assert.equal((await post({ ...start, action: 'reconcile' })).statusCode, 409)
  assert.equal((await post(start)).statusCode, 200)
  await board.wait()
  const version = store.plans.events().length
  assert.equal((await post(start)).statusCode, 200)
  for (const payload of [
    { ...start, run: randomUUID() },
    { ...start, action: 'reconcile' },
    { ...start, key: randomUUID() },
  ])
    assert.equal((await post(payload)).statusCode, 409)
  assert.equal(store.plans.events().length, version)
  const registration = task.command({ ...taskScope, op: 'register', key: 'register-toy' }).events[0]
  assert.ok(registration?.status === 'registered')
  task.command({ ...taskScope, op: 'start', baseSha: registration.baseSha, key: 'start-toy' })
  task.recover()
  const plan = await planner.run()
  const gate = plan.gate
  assert.ok(gate)
  await assert.rejects(board.read(AbortSignal.abort()), { name: 'AbortError' })
  const choice = { gate, choice: 'approve' }
  for (const path of ['/task', '/workspace']) {
    const other = await session(path)
    assert.equal((await post(choice, { cookie: other })).statusCode, 401)
    assert.equal((await app.inject({ url, headers: { host, cookie: other } })).statusCode, 401)
  }
  for (const invalid of [
    { origin: 'null' },
    { 'sec-fetch-site': 'none' },
    { 'x-forgecrade': 'task-v1' },
    { 'content-type': 'text/plain' },
  ])
    assert.equal((await post(JSON.stringify(choice), invalid)).statusCode, 403)
  assert.equal((await post({ ...choice, extra: 1 })).statusCode, 400)
  assert.equal(
    (await post({ ...choice, gate: { ...gate, commandHash: 'a'.repeat(64) } })).statusCode,
    409,
  )
  const key = randomUUID()
  const control = { run: gate.run, key, actor: 'local-reviewer', action: 'pause' }
  planner.control(control)
  assert.equal((await post(choice)).statusCode, 409)
  const response = await read()
  assert.equal(response.headers['cache-control'], 'no-store')
  assert.doesNotMatch(
    response.body,
    /worktree|threadId|runtimeRunId|binding|lease|pid|token|command"|key"|stderr|stdout|receipt/,
  )
  assert.ok(!response.body.includes(key) && !response.body.includes(root))
  const projected = Dashboard.parse(response.json())
  assert.ok(projected.plan?.paused)
  assert.ok(projected.task.review?.diff.includes('evidence.txt'))
  assert.deepEqual(projected.plan.reviews.find((r) => r.attempt === 2)?.change, {
    file: 'tax',
    before: '21',
    after: '22',
  })
  assert.equal(projected.plan.log.at(-1)?.detail, 'pause')
  planner.control({ ...control, key: randomUUID(), action: 'resume' })
  now = gate.expiresAt
  assert.equal((await post(choice)).statusCode, 409)
  assert.equal((await board.read(new AbortController().signal)).plan?.status, 'invalidated')
  assert.equal(git.target(), undefined)
  assert.equal(task.read().events.at(-1)?.status, 'awaiting_approval')
})
