import assert from 'node:assert/strict'
import { promisify } from 'node:util'
import { execFile, spawn } from 'node:child_process'
import { once } from 'node:events'
import { fileURLToPath } from 'node:url'
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
  symlinkSync,
  unlinkSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { taskScope, TaskView, type Gate } from '@forgecrade/contracts'
import { Conflict } from '@forgecrade/domain'
import { ToyPeer, ToyRepository, T3Task } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { TaskService } from '../task.js'
import { createServer } from '../server.js'
import { waitFor } from './task-barrier.js'
import { taskPath } from '../task-routes.js'

const register = { ...taskScope, key: 'register-toy', op: 'register' }
const decision = (gate: Gate) => ({
  ...taskScope,
  op: 'decide',
  gate,
  key: 'save-review',
  choice: 'approve',
})
function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'forge-task-'))
  const db = join(root, 'local.sqlite')
  let now = 2000
  let store = new Store(db, () => now)
  const git = new ToyRepository(root)
  const peer = new ToyPeer(git)
  const open = () => new TaskService(store.journal, git, peer)
  const reopen = () => {
    store.close()
    store = new Store(db, () => now)
    return open()
  }
  t.after(() => {
    store.close()
    rmSync(root, { recursive: true })
  })
  const start = () => {
    const service = open()
    const first = service.command(register).events[0]
    assert.ok(first?.status === 'registered')
    const command = { ...taskScope, op: 'start', baseSha: first.baseSha, key: 'start-toy' }
    service.command(command)
    return command
  }
  const pending = () => {
    start()
    const view = open().recover()
    const last = view.events.at(-1)
    assert.ok(last?.status === 'awaiting_approval')
    return last.gate
  }
  return {
    root,
    git,
    peer,
    open,
    reopen,
    start,
    pending,
    db,
    advance: (to: number) => {
      now = to
    },
    get store() {
      return store
    },
  }
}
test('register and start survive lost responses, a dispatch crash and a second SQLite client', (t) => {
  const f = fixture(t)
  const command = f.start()
  const original = readFileSync(join(f.git.repo, 'README.md'))
  const second = new Store(f.db, () => 2000)
  t.after(() => second.close())
  const other = new TaskService(second.journal, f.git, f.peer)
  assert.deepEqual(other.command(register), other.command(command))
  assert.throws(() => other.command({ ...command, baseSha: 'f'.repeat(40) }), Conflict)
  let calls = 0
  const send = f.peer.submit.bind(f.peer)
  f.peer.submit = (sha) => {
    calls++
    other.dispatch()
    send(sha)
    throw new Error('lost receipt')
  }
  f.reopen().dispatch()
  assert.equal(other.read().events.at(-1)?.status, 'dispatched')
  const [name] = readdirSync(f.git.trees)
  assert.ok(name)
  const file = join(f.git.trees, name, 'evidence.txt')
  const before = statSync(file, { bigint: true })
  const recovered = f.reopen().recover()
  assert.deepEqual(
    recovered.events.map((e) => e.status),
    ['registered', 'queued', 'dispatched', 'testing', 'awaiting_approval'],
  )
  assert.deepEqual(other.recover(), recovered)
  assert.deepEqual(f.reopen().command(command), recovered)
  assert.equal(calls, 1)
  assert.equal(statSync(file, { bigint: true }).mtimeNs, before.mtimeNs)
  assert.equal(f.git.original(), command.baseSha)
  assert.deepEqual(readFileSync(join(f.git.repo, 'README.md')), original)
  assert.equal(
    second.journal.advance(2, () => {
      throw new Error('stale writer')
    }),
    null,
  )
})
test('unknown outcome before effect stays paused across restart, never retries', (t) => {
  const f = fixture(t)
  f.start()
  let calls = 0
  f.peer.submit = () => {
    calls++
    throw new Error('offline')
  }
  f.open().dispatch()
  const paused = f.reopen().recover()
  assert.equal(paused.events.at(-1)?.status, 'paused')
  assert.deepEqual(f.reopen().recover(), paused)
  assert.equal(calls, 1)
  assert.deepEqual(
    readdirSync(f.root).filter((x) => x === 'state'),
    [],
  )
})
test('approval binds the complete context, is consumed once and survives a lost decision response', (t) => {
  const f = fixture(t)
  const gate = f.pending()
  const input = decision(gate)
  for (const delta of [
    { action: 'push' },
    { risk: 'high' },
    { destination: 'remote' },
    { projectId: 'other' },
    { branch: 'main' },
    { actor: 'other' },
    { attempt: 2 },
    { task: 'other' },
    { runId: 'other' },
    { baseSha: 'f'.repeat(40) },
    { diffHash: '0'.repeat(64) },
    { expiresAt: gate.expiresAt + 1 },
    { id: '3d162a95-ab48-4e51-98cc-b226cf329413' },
  ]) {
    assert.throws(() => f.open().command({ ...input, gate: { ...gate, ...delta } }))
  }
  assert.equal(f.open().read().events.length, 5)
  const approved = f.open().command(input)
  assert.equal(approved.events.at(-1)?.status, 'approved')
  assert.deepEqual(f.reopen().command(input), approved)
  assert.throws(() => f.open().command({ ...input, choice: 'reject' }), Conflict)
  assert.throws(() => f.open().command({ ...input, key: 'new-command' }), Conflict)
  assert.equal(f.git.original(), gate.baseSha)
})
test('expiry and malformed history cannot authorize completion', (t) => {
  const f = fixture(t)
  const gate = f.pending()
  f.advance(gate.expiresAt)
  assert.throws(() => f.open().command(decision(gate)), Conflict)
  const view = f.open().read()
  assert.throws(() => TaskView.parse({ ...view, events: view.events.slice(1) }))
  assert.throws(() =>
    TaskView.parse({
      ...view,
      events: view.events.map((e) =>
        e.status === 'awaiting_approval'
          ? { ...e, gate: { ...gate, expiresAt: gate.expiresAt + 1 } }
          : e,
      ),
    }),
  )
})
for (const scenario of ['file', 'symlink', 'runtime', 'original'] as const) {
  test('changed ' + scenario + ' invalidates pending evidence durably', (t) => {
    const f = fixture(t)
    const gate = f.pending()
    const file = join(f.git.trees, readdirSync(f.git.trees)[0] ?? '', 'evidence.txt')
    if (scenario === 'file') writeFileSync(file, 'edited')
    if (scenario === 'original') writeFileSync(join(f.git.repo, 'extra.txt'), 'change')
    if (scenario === 'symlink') {
      unlinkSync(file)
      symlinkSync(join(f.git.repo, 'README.md'), file)
    }
    if (scenario === 'runtime') writeFileSync(join(f.root, 'receipt.json'), '{')
    const invalid = f.reopen().command(decision(gate))
    assert.equal(invalid.events.at(-1)?.status, 'invalidated')
    assert.deepEqual(f.reopen().recover(), invalid)
    assert.throws(() => f.open().command({ ...decision(gate), key: 'try-again' }))
  })
}
test('failing fixture test never exposes untrusted file contents or issues a gate', (t) => {
  const f = fixture(t)
  f.start()
  f.open().dispatch()
  writeFileSync(
    join(f.git.trees, readdirSync(f.git.trees)[0] ?? '', 'evidence.txt'),
    'private diagnostic',
  )
  const view = f.reopen().recover()
  assert.equal(view.events.at(-1)?.status, 'failed')
  assert.doesNotMatch(JSON.stringify(view), /private diagnostic|diffHash/)
})
test('T3 refuses descriptive options and missing repeated evidence', () => {
  const flags =
    'FLAGS\n  --base-dir string\n  --json\n  --project string\n  --branch string\n  --title string\n  --provider string\n  --model string'
  assert.throws(
    () =>
      new T3Task((command) =>
        command === '--version' ? 't3 v0.1.16' : flags + '    See --worktree',
      ),
  )
  const runtime = new T3Task((...args) =>
    args[0] === '--version'
      ? 't3 v0.1.16'
      : args.includes('--help')
        ? flags + '\n  --worktree string'
        : '[]',
  )
  assert.throws(() => runtime.inspect('a'.repeat(40)))
})
test('pre-aborted runner and changed base block dispatch', (t) => {
  const f = fixture(t)
  const command = f.start()
  assert.throws(() => new ToyRepository(f.root, AbortSignal.abort()).original())
  writeFileSync(join(f.git.repo, 'README.md'), 'changed')
  let calls = 0
  f.peer.submit = () => {
    calls++
  }
  assert.equal(f.reopen().recover().events.at(-1)?.status, 'paused')
  assert.equal(calls, 0)
  assert.throws(() => f.git.assertReady(command.baseSha))
})
test('session, origin, CSRF, strict commands and durable SSE replay at the gateway', async (t) => {
  const f = fixture(t)
  const host = '127.0.0.1:4317'
  const app = createServer(
    () => {
      throw new Error()
    },
    'atlas-demo',
    4317,
    f.open(),
  )
  t.after(() => app.close())
  const page = await app.inject({
    url: '/task',
    headers: { host, 'sec-fetch-mode': 'navigate', 'sec-fetch-dest': 'document' },
  })
  const session = page.cookies[0]
  assert.ok(session?.httpOnly)
  const headers = {
    host,
    cookie: session.name + '=' + session.value,
    origin: 'http://' + host,
    'sec-fetch-site': 'same-origin',
    'x-forgecrade': 'task-v1',
    'content-type': 'application/json',
  }
  const post = (payload: object, extra = {}) =>
    app.inject({ method: 'POST', url: taskPath, payload, headers: { ...headers, ...extra } })
  for (const change of [
    { cookie: '' },
    { origin: '' },
    { 'sec-fetch-site': 'cross-site' },
    { 'x-forgecrade': '' },
  ]) {
    assert.ok([401, 403].includes((await post(register, change)).statusCode))
  }
  for (const [payload, status] of [
    ['{', 400],
    ['x'.repeat(1025), 413],
  ] as const) {
    const invalid = await app.inject({ method: 'POST', url: taskPath, headers, payload })
    assert.equal(invalid.statusCode, status)
    assert.deepEqual(invalid.json(), { code: 'invalid_request' })
  }
  assert.equal((await post({ ...register, command: 'other' })).statusCode, 400)
  assert.equal((await post({ ...register, projectId: 'other' })).statusCode, 400)
  assert.equal(f.open().read().events.length, 0)
  assert.equal((await app.inject({ url: taskPath + '/events', headers: { host } })).statusCode, 401)
  const workspace = await app.inject({
    url: '/workspace',
    headers: { host, 'sec-fetch-mode': 'navigate', 'sec-fetch-dest': 'document' },
  })
  const readOnly = workspace.cookies[0]
  assert.ok(readOnly)
  assert.equal(
    (await post(register, { cookie: readOnly.name + '=' + readOnly.value })).statusCode,
    401,
  )
  const [a, b] = await Promise.all([post(register), post(register)])
  assert.equal(a.statusCode, 200)
  assert.equal(a.body, b.body)
  const gate = f.pending()
  const result = await post({ ...decision(gate), choice: 'reject' })
  assert.equal(result.statusCode, 200)
  assert.equal(TaskView.parse(result.json()).events.at(-1)?.status, 'rejected')
  const replay = (id: string) =>
    app.inject({ url: taskPath + '/events', headers: { ...headers, 'last-event-id': id } })
  assert.equal((await replay('-1')).statusCode, 400)
  assert.equal((await replay('7')).statusCode, 409)
  const stream = await replay('3')
  assert.match(stream.headers['content-type']?.toString() ?? '', /text\/event-stream/)
  assert.deepEqual(stream.body.match(/^id: \d+$/gm), ['id: 4', 'id: 5', 'id: 6'])
  assert.doesNotMatch(stream.body, /\/tmp\/|cookie|receipt.json/)
  assert.equal((await replay('3')).body, stream.body)
})

function threadFixture(sha: string, status: 'completed' | 'failed' | 'cancelled') {
  const flags =
    'FLAGS\n  --base-dir string\n  --json\n  --project string\n  --branch string\n  --title string\n  --provider string\n  --model string\n  --worktree string'
  const name = 'factory-m2-task-a'
  const item = {
    title: 'forgecrade M2 ' + sha,
    projectId: 'toy',
    threadId: 'mcp:4cd71d69-09d2-47a6-ae62-a49587ba0335',
    latestRunId: 'run-1',
  }
  const thread = {
    ...item,
    branch: taskScope.branch,
    providerInstanceId: 'codex',
    worktreePath: '/fixture/state/worktrees/repo/' + name,
    runCount: 1,
    pendingRequestCount: 0,
    status,
  }
  const responses: { list: (typeof item)[]; detail: object; sends: number } = {
    list: [item],
    detail: thread,
    sends: 0,
  }
  const cli = (...args: string[]) => {
    if (args[0] === '--version') return 't3 v0.1.16'
    if (args.includes('--help')) return flags
    if (args[1] === 'start') {
      responses.sends++
      return ''
    }
    if (args[1] === 'list') return JSON.stringify(responses.list)
    assert.equal(args[1], 'show')
    return JSON.stringify({ thread: responses.detail, error: null })
  }
  return { item, thread, name, cli, responses }
}
test('ambiguous T3 identities, pending questions and changed run never pass the adapter', () => {
  const sha = 'a'.repeat(40)
  const { item, thread, cli, responses } = threadFixture(sha, 'completed')
  const runtime = new T3Task(cli)
  assert.equal(runtime.inspect(sha).status, 'completed')
  for (const delta of [
    { projectId: 'wrong' },
    { worktreePath: '/fixture/repo' },
    { latestRunId: 'other' },
    { status: 'running' },
  ]) {
    responses.detail = { ...thread, ...delta }
    assert.equal(runtime.inspect(sha).status, 'unknown')
  }
  for (const delta of [{ pendingRequestCount: 1 }, { runCount: 2 }, { branch: 'main' }]) {
    responses.detail = { ...thread, ...delta }
    assert.throws(() => runtime.inspect(sha))
  }
  responses.detail = thread
  responses.list = [item, item]
  assert.throws(() => runtime.inspect(sha))
})

test('interruption after receipt and before tests resumes a read-only check once', (t) => {
  const f = fixture(t)
  const { baseSha } = f.start()
  f.open().dispatch()
  const observed = f.peer.inspect(baseSha)
  assert.ok(observed.status === 'completed')
  f.store.journal.advance(3, () => ({ status: 'testing', binding: observed.binding }))
  let checks = 0
  const run = f.git.test.bind(f.git)
  f.git.test = (sha, name) => {
    checks++
    run(sha, name)
  }
  const recovered = f.reopen().recover()
  assert.equal(recovered.events.at(-1)?.status, 'awaiting_approval')
  assert.deepEqual(f.reopen().recover(), recovered)
  assert.equal(checks, 1)
})

test('two processes reconcile a late pause in one recovery without resubmitting', async (t) => {
  const f = fixture(t)
  const start = f.start()
  const send = f.peer.submit.bind(f.peer)
  const inspect = f.peer.inspect.bind(f.peer)
  let exit: Promise<unknown[]> | undefined
  let submissions = 0
  let reads = 0
  let modified: bigint | undefined
  f.peer.submit = (sha) => {
    submissions++
    const worker = spawn(
      process.execPath,
      [fileURLToPath(new URL('./paused-observer.js', import.meta.url)), f.root],
      { cwd: f.root, signal: t.signal, stdio: ['ignore', 'ignore', 'inherit'], timeout: 20000 },
    )
    exit = once(worker, 'exit')
    waitFor(f.root, 'missing')
    send(sha)
  }
  f.peer.inspect = (sha) => {
    const snapshot = inspect(sha)
    if (++reads === 1 && snapshot.status === 'completed') {
      modified = statSync(join(f.git.trees, snapshot.binding.worktree, 'evidence.txt'), {
        bigint: true,
      }).mtimeNs
      writeFileSync(join(f.root, 'completed'), '', { flag: 'wx' })
      waitFor(f.root, 'paused')
    }
    return snapshot
  }
  const result = f.open().recover()
  assert.ok(exit)
  assert.deepEqual(await exit, [0, null])
  assert.deepEqual(
    result.events.map((event) => event.status),
    ['registered', 'queued', 'dispatched', 'paused', 'testing', 'awaiting_approval'],
  )
  assert.equal(submissions, 1)
  assert.equal(reads, 3) // first observation, one fresh observation and the final evidence check
  const trees = readdirSync(f.git.trees)
  assert.equal(trees.length, 1)
  assert.equal(
    statSync(join(f.git.trees, trees[0] ?? '', 'evidence.txt'), { bigint: true }).mtimeNs,
    modified,
  )
  assert.deepEqual(f.reopen().command(start), result)
})

for (const status of ['failed', 'cancelled'] as const) {
  test(
    'T3 ' + status + ' requires the exact worktree and SHA even without an artifact',
    async (t) => {
      const f = fixture(t)
      const sha = f.git.provision()
      const { thread, name, cli, responses } = threadFixture(sha, status)
      const runtime = new T3Task(cli, f.git)
      const service = new TaskService(f.store.journal, f.git, runtime)
      service.command(register)
      service.command({ ...taskScope, op: 'start', baseSha: sha, key: 'start-toy' })
      const paused = service.recover()
      assert.equal(paused.events.at(-1)?.status, 'paused')
      const tree = f.git.createFixtureTree(sha, name)
      for (const delta of [
        { worktreePath: '/fixture/state/worktrees/repo/not-a-task' },
        { latestRunId: 'other' },
        { projectId: 'other' },
        { threadId: 'wrong' },
      ]) {
        responses.detail = { ...thread, ...delta }
        assert.deepEqual(service.recover(), paused)
      }
      responses.detail = thread
      const git = (...args: string[]) =>
        promisify(execFile)(
          'git',
          [
            '-c',
            'core.hooksPath=/dev/null',
            '-c',
            'user.name=Fixture',
            '-c',
            'user.email=fixture@example.invalid',
            ...args,
          ],
          {
            cwd: tree,
            signal: t.signal,
            env: {
              PATH: '/usr/bin:/bin',
              GIT_CONFIG_GLOBAL: '/dev/null',
              GIT_CONFIG_NOSYSTEM: '1',
            },
            timeout: 5000,
          },
        )
      await git('commit', '--allow-empty', '-qm', 'changed revision')
      assert.deepEqual(service.recover(), paused)
      await git('update-ref', 'HEAD', sha)
      assert.equal(existsSync(join(tree, 'evidence.txt')), false)
      const failed = service.recover()
      assert.equal(failed.events.at(-1)?.status, 'failed')
      assert.deepEqual(service.recover(), failed)
      assert.equal(responses.sends, 1)
    },
  )
}
