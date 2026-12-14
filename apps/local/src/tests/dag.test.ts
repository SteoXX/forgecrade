import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import {
  closeSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { PlanV1, PreviewContextV1, ExecutionEvent } from '@forgecrade/contracts'
import { previewDigest, previewJson } from '@forgecrade/domain'
import { acquireDirectory, env } from '@forgecrade/runtime'
import { DagCollision, DagGit } from '../dag-git.js'
import { codaPlan, codaTape } from './coda/dag-fixture.js'
import { codaDagAvailable, codaInputs } from './coda/dag-profile.js'
import { baseSha, generate, git, type CaseId } from './coda/fixture.js'
import { check, manifest } from './coda/oracle.js'

const cli = new URL('../cli.js', import.meta.url).pathname
const sandbox = codaDagAvailable()
const namespace = {
  skip: !sandbox && 'Requires the Coda Bubblewrap and Node capabilities',
  timeout: 45_000,
}

function sync(args: string[], expected = 0): unknown {
  const result = spawnSync(process.execPath, ['--no-warnings', cli, ...args], {
    env,
    encoding: 'utf8',
    timeout: 15_000,
  })
  assert.equal(result.status, expected, result.stderr || result.stdout)
  const output: unknown = JSON.parse(result.stdout)
  return output
}

function launch(args: string[], preload?: string) {
  // The parent test imposes a hard process deadline even if cooperative stop stalls.
  const child = spawn(
    process.execPath,
    ['--no-warnings', ...(preload ? ['--import', preload] : []), cli, ...args],
    { env, timeout: 25_000, killSignal: 'SIGKILL', stdio: ['ignore', 'pipe', 'pipe'] },
  )
  const done = new Promise<{
    code: number | null
    signal: NodeJS.Signals | null
    stdout: string
    stderr: string
  }>((resolve, reject) => {
    let stdout = ''
    let stderr = ''
    child.stdout.on('data', (data: Buffer) => {
      stdout += data.toString()
    })
    child.stderr.on('data', (data: Buffer) => {
      stderr += data.toString()
    })
    child.once('error', reject)
    child.once('close', (code, signal) => resolve({ code, signal, stdout, stderr }))
  })
  return { child, done }
}

function report(value: unknown) {
  assert.ok(value && typeof value === 'object' && 'status' in value && 'events' in value)
  assert.ok(Array.isArray(value.events))
  return {
    ...value,
    events: value.events.map((event: unknown) => {
      assert.ok(event && typeof event === 'object' && 'sequence' in event)
      // The public report adds sequence numbers to the durable event body.
      const { sequence, ...body } = event
      assert.ok(typeof sequence === 'number')
      return { sequence, ...ExecutionEvent.parse(body) }
    }),
  }
}

function setup(t: TestContext, caseId: CaseId, variant = 'normal') {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-dag-test-'))
  t.after(() => rmSync(root, { force: true, recursive: true }))
  const projects = join(root, 'projects')
  mkdirSync(projects)
  const repo = join(projects, 'Coda')
  generate(repo)
  const key = { runId: 'offline-' + caseId, revision: 1 }
  const state = join(root, 'state')
  const target = [key.runId, String(key.revision)]
  const { brief, manifest: policy } = codaInputs(caseId, 'Coda', key)
  const briefPath = join(root, 'brief.json')
  const manifestPath = join(root, 'manifest.json')
  const replyPath = join(root, 'reply.json')
  const tapePath = join(root, 'tape.json')
  const write = (path: string, value: unknown) => writeFileSync(path, previewJson(value))
  write(briefPath, brief)
  write(manifestPath, policy)
  const contextReply = sync(['plan-preview-context', projects, briefPath, manifestPath])
  assert.ok(
    contextReply &&
      typeof contextReply === 'object' &&
      'context' in contextReply &&
      'contextDigest' in contextReply &&
      typeof contextReply.contextDigest === 'string',
  )
  const context = PreviewContextV1.parse(contextReply.context)
  const plan = codaPlan(context, caseId)
  if (variant === 'unordered') plan.nodes.at(-1)?.needs.pop()
  if (variant === 'active-stop') plan.limits.maxAuthors = 1
  const tape = codaTape(repo, codaPlan(context, caseId), caseId)
  const first = tape.nodes[0]
  assert.ok(first)
  const suite = first.edits[1]
  assert.ok(suite)
  if (variant === 'failure') suite.text += "\ntest('regression', () => assert.fail('synthetic'))\n"
  if (variant === 'timeout' || variant === 'active-stop')
    suite.text += "\ntest('slow', () => new Promise(resolve => setTimeout(resolve, 8000)))\n"
  if (variant === 'outside') suite.path = 'unlisted.mjs'
  write(tapePath, tape)
  write(replyPath, {
    version: 1,
    kind: 'proposal',
    contextDigest: contextReply.contextDigest,
    plan,
  })
  if (variant === 'unordered') {
    refusal(
      sync(['plan-preview', state, projects, briefPath, manifestPath, replyPath], 2),
      'unordered_access',
    )
  } else {
    const proposal = sync(['plan-preview', state, projects, briefPath, manifestPath, replyPath])
    assert.ok(
      proposal &&
        typeof proposal === 'object' &&
        'kind' in proposal &&
        proposal.kind === 'proposal',
    )
  }
  const digest = previewDigest(previewJson(PlanV1.parse(plan)))
  const confirm = () => sync(['plan-preview-confirm', state, projects, ...target, digest])
  const run = ['plan-run', state, projects, ...target, digest, tapePath]
  const status = ['plan-run-status', state, ...target]
  const work = join(state, 'dag-' + previewDigest(previewJson(key)), 'repo')
  // Register real local work in the original repository, with index and working
  // tree deliberately different from the selected commit.
  writeFileSync(join(repo, 'cli.mjs'), '// local staged draft\n')
  git(repo, 'add', '--', 'cli.mjs')
  writeFileSync(join(repo, 'cli.mjs'), '// local unstaged draft\n')
  writeFileSync(join(repo, 'scratch'), 'untracked synthetic note\n')
  const inventory = () =>
    readdirSync(repo, { recursive: true, withFileTypes: true })
      .filter((entry) => entry.isFile())
      .map(({ parentPath, name }) => join(parentPath, name))
      .sort()
      .map((path) => [path.slice(repo.length), previewDigest(readFileSync(path))] as const)
  const before = inventory()
  return {
    root,
    state,
    projects,
    repo,
    target,
    run,
    status,
    work,
    confirm,
    plan,
    tape,
    tapePath,
    policy,
    unchanged: () => assert.deepEqual(inventory(), before),
  }
}

async function waitFor(status: string[], predicate: (events: ExecutionEvent[]) => boolean) {
  const until = performance.now() + 10_000
  while (performance.now() < until) {
    const result = spawnSync(process.execPath, ['--no-warnings', cli, ...status], {
      env,
      encoding: 'utf8',
      timeout: 3000,
    })
    if (!result.status && result.stdout) {
      const current = report(JSON.parse(result.stdout))
      if (predicate(current.events)) return current
    }
    await delay(50)
  }
  throw new Error('DAG status did not reach the requested event')
}

function refusal(value: unknown, reason: string) {
  assert.ok(value && typeof value === 'object' && 'reason' in value)
  assert.equal(value.reason, reason)
}

test('Coda and preview digests have a verifiable bridge and current confirmation grants no execution', (t) => {
  const f = setup(t, 'q1')
  const a = manifest('q1')
  assert.deepEqual(f.policy.source, {
    briefDigest: a.case.briefDigest,
    suiteDigest: a.case.suiteDigest,
  })
  assert.equal(a.case.caseId, f.plan.case.caseId)
  assert.equal(a.case.baseSha, f.plan.case.baseSha)
  assert.equal(a.case.environmentDigest, f.plan.case.environmentDigest)
  assert.equal(previewDigest(previewJson(a.brief)), f.policy.source.briefDigest)
  assert.equal(previewDigest(previewJson(a.suite)), f.policy.source.suiteDigest)
  assert.equal(previewDigest(previewJson(f.policy)), f.plan.case.suiteDigest)
  refusal(sync(f.run, 2), 'preview_unconfirmed')
  f.confirm()
  refusal(sync(f.status, 2), 'execution_unavailable')
  refusal(sync([...f.run.slice(0, 5), 'f'.repeat(64), ...f.run.slice(6)], 2), 'digest_mismatch')
  f.unchanged()

  const other = setup(t, 'q2', 'outside')
  other.confirm()
  refusal(sync(other.run, 2), 'file_scope')
  other.unchanged()
})

test('interfering unordered writers and readers never reach execution', (t) => {
  const f = setup(t, 'q1', 'unordered')
  refusal(sync(f.run, 2), 'revision_conflict')
  f.unchanged()
})

test('a denied Bubblewrap probe refuses execution without preparing a repository', async (t) => {
  const f = setup(t, 'q1')
  f.confirm()
  const preload = join(f.root, 'deny-namespace.mjs')
  writeFileSync(
    preload,
    `
    import childProcess from 'node:child_process'
    import { syncBuiltinESMExports } from 'node:module'
    const spawnSync = childProcess.spawnSync
    childProcess.spawnSync = function (file, args, options) {
      return file === '/usr/bin/bwrap'
        ? spawnSync.call(this, '/usr/bin/false', [], options)
        : spawnSync.call(this, file, args, options)
    }
    syncBuiltinESMExports()
  `,
  )
  const result = await launch(f.run, preload).done
  assert.equal(result.code, 2, result.stderr || result.stdout)
  refusal(JSON.parse(result.stdout), 'execution_unavailable')
  refusal(sync(f.status, 2), 'execution_unavailable')
  assert.throws(() => readdirSync(f.work), { code: 'ENOENT' })
  f.unchanged()
})

for (const caseId of ['q1', 'q2'] as const) {
  test(
    caseId + ' reaches aggregate QA with exact ancestry and repeatable candidate',
    namespace,
    async (t) => {
      let known: string | undefined
      for (let repetition = 0; repetition < 3; repetition++) {
        const f = setup(t, caseId)
        f.confirm()
        const result = report(sync(f.run))
        assert.equal(result.status, 'qa_passed')
        assert.ok('candidateSha' in result && typeof result.candidateSha === 'string')
        const candidate = result.candidateSha
        known ??= candidate
        assert.equal(candidate, known)
        const reservations = result.events.filter((event) => event.kind === 'reserve')
        const authors = reservations.filter(({ role }) => role === 'author')
        assert.equal(authors.length, 3)
        const commits = result.events.filter((event) => event.kind === 'commit')
        const steps = result.events.filter((event) => event.kind === 'dispatch')
        const receipts = result.events.filter((event) => event.kind === 'check_receipt')
        const settles = result.events.filter((event) => event.kind === 'settle')
        const [a, b, c] = f.plan.nodes.map(({ id }) =>
          steps.find(({ attempt }) => attempt.nodeId === id),
        )
        assert.ok(a && b && c)
        if (caseId === 'q1') {
          const first = commits.find(({ attemptId }) => attemptId === a.attempt.attemptId)
          const second = commits.find(({ attemptId }) => attemptId === b.attempt.attemptId)
          assert.ok(first && second)
          assert.ok(b.sequence < first.sequence && a.sequence < second.sequence)
          const parents = [first.sha, second.sha]
          assert.deepEqual(c.attempt.parentShas, parents)
          assert.equal(
            git(f.work, 'show', '-s', '--format=%P', c.attempt.inputSha),
            parents.join(' '),
          )
          const firstEnd = settles.find(({ attemptId }) => attemptId === a.attempt.attemptId)
          const secondEnd = settles.find(({ attemptId }) => attemptId === b.attempt.attemptId)
          assert.ok(firstEnd && secondEnd)
          assert.ok(b.at < firstEnd.at && a.at < secondEnd.at)
          assert.ok(c.sequence > firstEnd.sequence && c.sequence > secondEnd.sequence)
        } else {
          const firstEnd = settles.find(({ attemptId }) => attemptId === a.attempt.attemptId)
          assert.ok(firstEnd && b.sequence > firstEnd.sequence)
          assert.equal(c.attempt.parentShas.length, 1)
        }
        assert.equal(git(f.work, 'show', '-s', '--format=%P', candidate), c.attempt.inputSha)
        assert.deepEqual(
          commits.find(({ attemptId }) => attemptId === c.attempt.attemptId)?.paths,
          ['cli.mjs', 'test/cli.test.mjs'],
        )
        const qa = receipts.filter(({ check: receipt }) => receipt.candidateSha === candidate)
        assert.deepEqual(
          qa.map(({ check: receipt }) => [receipt.checkId, receipt.passed, receipt.total]),
          [
            ['cli', 3, 3],
            ['unit', 4, 4],
            ['cli', 3, 3],
            ['legacy', 2, 2],
          ],
        )
        const intents = result.events.filter((event) => event.kind === 'check_intent')
        assert.equal(intents.length, receipts.length)
        for (const [index, intent] of intents.entries())
          assert.ok(
            intent.sequence < (receipts[index]?.sequence ?? 0) &&
              (receipts[index]?.sequence ?? 0) < (intents[index + 1]?.sequence ?? Infinity),
          )
        assert.equal(
          git(f.work, 'for-each-ref', 'refs/heads'),
          git(f.work, 'for-each-ref', 'refs/heads/main'),
        )
        assert.equal(git(f.repo, 'for-each-ref', 'refs/forgecrade'), '')
        assert.deepEqual(sync(f.run), result)
        const sealed = await check(f.work, candidate, caseId, 'sealed')
        assert.equal(sealed.receipt.status, 'pass')
        f.unchanged()
        t.diagnostic(
          previewJson({
            candidate,
            authors: authors.length,
            dispatch: steps.map(({ attempt, at }) => ({
              node: attempt.nodeId,
              parents: attempt.parentShas,
              input: attempt.inputSha,
              started: at - (result.events[0]?.at ?? at),
              committed:
                (commits.find(({ attemptId }) => attemptId === attempt.attemptId)?.at ?? at) -
                (result.events[0]?.at ?? at),
              settled:
                (settles.find(({ attemptId }) => attemptId === attempt.attemptId)?.at ?? at) -
                (result.events[0]?.at ?? at),
              paths: commits.find(({ attemptId }) => attemptId === attempt.attemptId)?.paths ?? [],
            })),
            checked: intents.length,
            sealed: [sealed.receipt.passed, sealed.receipt.total],
            durationMs: (result.events.at(-1)?.at ?? 0) - (result.events[0]?.at ?? 0),
            originalUnchanged: true,
          }),
        )
      }
    },
  )
}

for (const variant of ['failure', 'timeout']) {
  test('a ' + variant + ' in the parent excludes its dependents', namespace, (t) => {
    const f = setup(t, 'q1', variant)
    f.confirm()
    const result = report(sync(f.run, 2))
    assert.equal(result.status, 'failed')
    assert.ok(
      result.events.some(
        (event) =>
          event.kind === 'check_receipt' &&
          event.check.status === (variant === 'failure' ? 'fail' : 'timeout'),
      ),
    )
    assert.ok(
      !result.events.some((event) => event.kind === 'dispatch' && event.attempt.nodeId === 'wire'),
    )
    assert.ok(result.events.filter(({ kind }) => kind === 'commit').length >= 2)
    f.unchanged()
  })
}

test(
  'stop while QA waits and double launch leave one owner and reap before reporting stopped',
  namespace,
  async (t) => {
    const f = setup(t, 'q1')
    f.confirm()
    const lock = acquireDirectory(f.projects)
    const first = launch(f.run)
    try {
      await waitFor(f.status, (events) =>
        events.some((event) => event.kind === 'commit' && event.paths.length > 0),
      )
      const duplicate = report(sync(f.run))
      assert.equal(duplicate.status, 'running')
      assert.equal(duplicate.events.filter(({ kind }) => kind === 'authorize').length, 1)
      const stop = report(sync(['plan-run-stop', f.state, ...f.target]))
      assert.equal(stop.status, 'stopping')
      const result = await first.done
      assert.equal(result.code, 0, result.stderr || result.stdout)
      const stopped = report(JSON.parse(result.stdout))
      assert.equal(stopped.status, 'stopped')
      assert.ok(!stopped.events.some(({ kind }) => kind === 'check_intent'))
      const requested = stopped.events.find(({ kind }) => kind === 'stop')
      const finished = stopped.events.at(-1)
      assert.ok(requested && finished && finished.at - requested.at < 3000)
      t.diagnostic('stopMs=' + (finished.at - requested.at))
      assert.deepEqual(sync(['plan-run-reconcile', f.state, ...f.target]), stopped)
      assert.deepEqual(sync(f.run), stopped)
      f.unchanged()
    } finally {
      closeSync(lock)
      first.child.kill()
      await first.done
    }
  },
)

test(
  'base drift while waiting for the QA lock invalidates the authorized effects',
  namespace,
  async (t) => {
    const f = setup(t, 'q1')
    f.confirm()
    const lock = acquireDirectory(f.projects)
    const active = launch(f.run)
    try {
      await waitFor(f.status, (events) =>
        events.some((event) => event.kind === 'commit' && event.paths.length > 0),
      )
      const tree = git(f.repo, 'rev-parse', 'main^{tree}')
      const drift = git(f.repo, 'commit-tree', tree, '-p', baseSha, '-m', 'Operator moved base')
      git(f.repo, 'update-ref', 'refs/heads/main', drift, baseSha)
    } finally {
      closeSync(lock)
    }
    const done = await active.done
    assert.equal(done.code, 2, done.stderr || done.stdout)
    const paused = report(JSON.parse(done.stdout))
    assert.equal('reason' in paused && paused.reason, 'base_drift')
    assert.ok(!paused.events.some(({ kind }) => kind === 'check_intent'))
  },
)

test('one execution deadline covers time waiting for the shared QA lock', namespace, async (t) => {
  const f = setup(t, 'q1')
  f.confirm()
  const marker = join(f.root, 'deadline')
  const preload = join(f.root, 'deadline.mjs')
  writeFileSync(
    preload,
    `
    import { existsSync } from 'node:fs'
    const now = Date.now
    Date.now = () => now() + (existsSync(${JSON.stringify(marker)}) ? 721000 : 0)
  `,
  )
  const lock = acquireDirectory(f.projects)
  const active = launch(f.run, preload)
  try {
    await waitFor(f.status, (events) =>
      events.some((event) => event.kind === 'commit' && event.paths.length > 0),
    )
    writeFileSync(marker, '')
    const done = await active.done
    assert.equal(done.code, 2, done.stderr || done.stdout)
    const expired = report(JSON.parse(done.stdout))
    assert.equal('reason' in expired && expired.reason, 'deadline')
    assert.ok(!expired.events.some(({ kind }) => kind === 'check_intent'))
    assert.ok(
      !expired.events.some((event) => event.kind === 'dispatch' && event.attempt.nodeId === 'wire'),
    )
    f.unchanged()
  } finally {
    closeSync(lock)
    active.child.kill()
    await active.done
  }
})

test('stop during isolated Node QA waits for the sandbox to exit', namespace, async (t) => {
  const f = setup(t, 'q1', 'active-stop')
  f.confirm()
  const marker = join(f.root, 'sandbox-pid')
  const preload = join(f.root, 'observe-sandbox.mjs')
  writeFileSync(
    preload,
    `
    import childProcess from 'node:child_process'
    import { writeFileSync } from 'node:fs'
    import { syncBuiltinESMExports } from 'node:module'
    const spawn = childProcess.spawn
    childProcess.spawn = function (file, args, ...rest) {
      const child = spawn.call(this, file, args, ...rest)
      if (file === '/usr/bin/bwrap' && args.includes('--test') && child.pid)
        writeFileSync(${JSON.stringify(marker)}, String(child.pid), { flag: 'a' })
      return child
    }
    syncBuiltinESMExports()
  `,
  )
  const active = launch(f.run, preload)
  try {
    let pid: number | undefined
    const limit = performance.now() + 10_000
    while (!pid && performance.now() < limit) {
      try {
        pid = Number(readFileSync(marker, 'utf8'))
      } catch {
        await delay(25)
      }
    }
    assert.ok(pid)
    sync(['plan-run-stop', f.state, ...f.target])
    const done = await active.done
    assert.equal(done.code, 0, done.stderr || done.stdout)
    const stopped = report(JSON.parse(done.stdout))
    assert.equal(stopped.status, 'stopped')
    assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' })
    assert.ok(
      stopped.events.some(
        (event) => event.kind === 'check_receipt' && event.check.reason === 'aborted',
      ),
    )
    f.unchanged()
  } finally {
    active.child.kill()
    await active.done
  }
})

test(
  'loss of a commit receipt preserves the private work and pauses without redispatch',
  namespace,
  async (t) => {
    const f = setup(t, 'q1')
    f.confirm()
    const preload = join(f.root, 'kill-before-receipt.mjs')
    writeFileSync(
      preload,
      `
    import { DatabaseSync } from 'node:sqlite'
    const prepare = DatabaseSync.prototype.prepare
    DatabaseSync.prototype.prepare = function (sql) {
      const stmt = prepare.call(this, sql)
      if (sql.startsWith('INSERT INTO execution_events')) {
        const run = stmt.run
        stmt.run = function (...args) {
          const event = JSON.parse(args[3])
          if (event.kind === 'commit' && event.paths.length) process.kill(process.pid, 'SIGKILL')
          return run.apply(this, args)
        }
      }
      return stmt
    }
  `,
    )
    const active = launch(f.run, preload)
    const result = await active.done
    assert.equal(result.signal, 'SIGKILL', result.stderr || result.stdout)
    const refs = git(f.work, 'for-each-ref', '--format=%(objectname)', 'refs/forgecrade/attempts')
    assert.match(refs, /^[a-f0-9]{40}/)
    const running = report(sync(f.status))
    assert.ok(!running.events.some((event) => event.kind === 'commit' && event.paths.length))
    const paused = report(sync(['plan-run-reconcile', f.state, ...f.target], 2))
    assert.equal('reason' in paused && paused.reason, 'unknown_result')
    assert.deepEqual(sync(f.run, 2), paused)
    assert.equal(
      git(f.work, 'for-each-ref', '--format=%(objectname)', 'refs/forgecrade/attempts'),
      refs,
    )
    f.unchanged()
  },
)

test('a Git merge collision preserves both exact private commits', async (t) => {
  const f = setup(t, 'q1')
  const repo = join(f.root, 'repo')
  generate(repo)
  const change = (name: string) => {
    writeFileSync(join(repo, 'cli.mjs'), name + '\n')
    git(repo, 'add', '--', 'cli.mjs')
    const tip = git(repo, 'commit-tree', git(repo, 'write-tree'), '-p', baseSha, '-m', name)
    git(repo, 'update-ref', 'refs/forgecrade/attempts/' + name, tip, '')
    return { sha: tip, attemptId: name }
  }
  const parents = [change('left'), change('right')]
  const workspace = new DagGit(f.root, baseSha, AbortSignal.timeout(5000), async () => {})
  await assert.rejects(workspace.input(parents), DagCollision)
  for (const { sha, attemptId } of parents)
    assert.equal(
      git(repo, 'show-ref', '--verify', '--hash', 'refs/forgecrade/attempts/' + attemptId),
      sha,
    )
  f.unchanged()
})
