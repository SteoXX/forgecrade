import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import {
  closeSync,
  existsSync,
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
import { env, tryAcquireHostQa } from '@forgecrade/runtime'
import { PreviewJournal } from '@forgecrade/store'
import { executeDag } from '../dag.js'
import { DagCollision, DagGit } from '../dag-git.js'
import { PreviewProjects } from '../preview.js'
import { codaPlan, codaTape } from './coda/dag-fixture.js'
import { codaDagAvailable, codaDagProfile, codaInputs } from './coda/dag-profile.js'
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
  if (variant === 'small-budget') plan.limits.maxAttempts = 6
  if (variant === 'mixed-reverse') plan.nodes.reverse()
  const tape = codaTape(repo, codaPlan(context, caseId), caseId)
  const first = tape.nodes[0]
  assert.ok(first)
  const suite = first.edits[1]
  assert.ok(suite)
  if (variant === 'failure' || variant.startsWith('mixed'))
    suite.text += "\ntest('regression', () => assert.fail('synthetic'))\n"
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
    brief,
    replyPath,
    manifestPath,
    briefPath,
    digest,
    key,
    unchanged: () => assert.deepEqual(inventory(), before),
  }
}

async function holdQaLock() {
  // The delivery test file exercises the same host lock in parallel.
  // Reserve it before starting the process or the synthetic clock under test.
  const deadline = AbortSignal.timeout(20_000)
  while (true) {
    const fd = tryAcquireHostQa(deadline)
    if (fd !== null) return fd
    await delay(50, undefined, { signal: deadline })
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
    const lock = await holdQaLock()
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
    const lock = await holdQaLock()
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
  const lock = await holdQaLock()
  const journal = new PreviewJournal(join(f.state, 'preview.sqlite'), 'execute')
  const projects = new PreviewProjects(
    f.projects,
    new URL('../../../../', import.meta.url).pathname,
  )
  let now = Date.now()
  const active = executeDag(
    journal,
    projects,
    f.state,
    f.key,
    f.digest,
    f.tape,
    codaDagProfile('q1'),
    {
      now: () => now,
    },
  )
  try {
    await waitFor(f.status, (events) =>
      events.some((event) => event.kind === 'commit' && event.paths.length > 0),
    )
    now += 721_000
    const expired = await active
    assert.equal(expired.reason, 'deadline')
    assert.ok(!expired.events.some(({ kind }) => kind === 'check_intent'))
    assert.ok(
      !expired.events.some((event) => event.kind === 'dispatch' && event.attempt.nodeId === 'wire'),
    )
    f.unchanged()
  } finally {
    now += 721_000
    await active.catch(() => {})
    journal.close()
    closeSync(lock)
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

function revision(f: ReturnType<typeof setup>, number: number) {
  writeFileSync(f.briefPath, previewJson({ ...f.brief, revision: number }))
  const output = sync(['plan-preview-context', f.projects, f.briefPath, f.manifestPath])
  assert.ok(output && typeof output === 'object' && 'contextDigest' in output)
  writeFileSync(
    f.replyPath,
    previewJson({
      version: 1,
      kind: 'question',
      question: 'Quale scenario usare?',
      contextDigest: output.contextDigest,
    }),
  )
  return ['plan-preview', f.state, f.projects, f.briefPath, f.manifestPath, f.replyPath]
}

async function untilFile(path: string) {
  const end = performance.now() + 10_000
  while (!existsSync(path) && performance.now() < end) await delay(20)
  assert.ok(existsSync(path), 'Expected the child to reach the barrier')
}

function preload(f: ReturnType<typeof setup>, code: string) {
  const path = join(f.root, 'instrument.mjs')
  writeFileSync(path, code)
  return path
}

test('the tenth planner reservation after restart dispatches no peer', async (t) => {
  const f = setup(t, 'q1')
  for (let number = 2; number <= 9; number++) sync(revision(f, number))
  const marker = join(f.root, 'tenth-dispatch')
  const result = await launch(
    revision(f, 10),
    preload(
      f,
      `
    import fs from 'node:fs'
    import { syncBuiltinESMExports } from 'node:module'
    const open = fs.openSync
    fs.openSync = function (path, ...args) {
      if (path === ${JSON.stringify(f.replyPath)})
        fs.writeFileSync(${JSON.stringify(marker)}, '')
      return open.call(this, path, ...args)
    }
    syncBuiltinESMExports()
  `,
    ),
  ).done
  assert.equal(result.code, 2, result.stderr || result.stdout)
  refusal(JSON.parse(result.stdout), 'budget')
  assert.equal(existsSync(marker), false)
  const events = sync(['plan-preview-events', f.state, f.target[0] ?? '', '0'])
  assert.ok(
    events && typeof events === 'object' && 'receipts' in events && Array.isArray(events.receipts),
  )
  assert.equal(events.receipts.length, 18)
})

for (const mode of ['stopped', 'deadline'] as const) {
  test(mode + ' during bootstrap prevents the next Git command', namespace, async (t) => {
    const f = setup(t, 'q1')
    f.confirm()
    const hit = join(f.root, 'init')
    const release = join(f.root, 'release')
    const extra = join(f.root, 'extra')
    const child = launch(
      f.run,
      preload(
        f,
        `
      import cp from 'node:child_process'
      import fs from 'node:fs'
      import { syncBuiltinESMExports } from 'node:module'
      const hit = ${JSON.stringify(hit)}
      const release = ${JSON.stringify(release)}
      const now = Date.now
      if (${JSON.stringify(mode)} === 'deadline')
        Date.now = () => now() + (fs.existsSync(release) ? 721000 : 0)
      function relevant(file, args, options) {
        return file === '/usr/bin/git' && options.cwd === ${JSON.stringify(f.work)}
      }
      function seen(args) {
        if (args.includes('init')) fs.writeFileSync(hit, '')
        else fs.writeFileSync(${JSON.stringify(extra)}, '')
      }
      const syncGit = cp.execFileSync
      cp.execFileSync = function (file, args, options) {
        if (relevant(file, args, options)) {
          seen(args)
          if (args.includes('init')) {
            while (!fs.existsSync(release)) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20)
          }
        }
        return syncGit.call(this, file, args, options)
      }
      const asyncGit = cp.execFile
      cp.execFile = function (file, args, options, cb) {
        if (!relevant(file, args, options)) return asyncGit.call(this, file, args, options, cb)
        seen(args)
        return asyncGit.call(this, file, args, options, (...result) => {
          if (!args.includes('init')) return cb(...result)
          const held = setInterval(() => {
            if (fs.existsSync(release)) { clearInterval(held); cb(...result) }
          }, 20)
        })
      }
      syncBuiltinESMExports()
    `,
      ),
    )
    try {
      await untilFile(hit)
      if (mode === 'stopped') sync(['plan-run-stop', f.state, ...f.target])
      writeFileSync(release, '')
      const result = await child.done
      assert.equal(result.code, mode === 'stopped' ? 0 : 2, result.stderr || result.stdout)
      refusal(JSON.parse(result.stdout), mode)
      assert.equal(existsSync(extra), false, 'Git ran after bootstrap was invalidated')
      f.unchanged()
    } finally {
      writeFileSync(release, '')
      child.child.kill()
      await child.done
    }
  })
}

test(
  'QA contends with a second execution under a different project and state root',
  namespace,
  async (t) => {
    const first = setup(t, 'q1')
    const second = setup(t, 'q2')
    first.confirm()
    second.confirm()
    const entered = join(first.root, 'holding-qa')
    const released = join(first.root, 'release-qa')
    const lockProbe = join(second.root, 'lock-probe')
    const a = launch(
      first.run,
      preload(
        first,
        `
    import { DatabaseSync } from 'node:sqlite'
    import fs from 'node:fs'
    const prepare = DatabaseSync.prototype.prepare
    DatabaseSync.prototype.prepare = function (sql) {
      const stmt = prepare.call(this, sql)
      if (sql.startsWith('INSERT INTO execution_events')) {
        const run = stmt.run
        stmt.run = function (...args) {
          if (JSON.parse(args[3]).kind === 'check_intent' && !fs.existsSync(${JSON.stringify(entered)})) {
            fs.writeFileSync(${JSON.stringify(entered)}, '')
            while (!fs.existsSync(${JSON.stringify(released)}))
              Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20)
          }
          return run.apply(this, args)
        }
      }
      return stmt
    }
  `,
      ),
    )
    await untilFile(entered)
    const b = launch(
      second.run,
      preload(
        second,
        `
    import cp from 'node:child_process'
    import fs from 'node:fs'
    import { DatabaseSync } from 'node:sqlite'
    import { syncBuiltinESMExports } from 'node:module'
    let workCommitted = false
    const prepare = DatabaseSync.prototype.prepare
    DatabaseSync.prototype.prepare = function (sql) {
      const stmt = prepare.call(this, sql)
      if (sql.startsWith('INSERT INTO execution_events')) {
        const run = stmt.run
        stmt.run = function (...args) {
          const event = JSON.parse(args[3])
          if (event.kind === 'commit' && event.paths.length) workCommitted = true
          return run.apply(this, args)
        }
      }
      return stmt
    }
    const original = cp.spawnSync
    cp.spawnSync = function (file, ...args) {
      const result = original.call(this, file, ...args)
      if (file === 'flock' && workCommitted && !fs.existsSync(${JSON.stringify(lockProbe)}))
        fs.writeFileSync(${JSON.stringify(lockProbe)}, String(result.status))
      return result
    }
    syncBuiltinESMExports()
  `,
      ),
    )
    try {
      await untilFile(lockProbe)
      assert.equal(readFileSync(lockProbe, 'utf8'), '75')
      assert.ok(!report(sync(second.status)).events.some(({ kind }) => kind === 'check_intent'))
      writeFileSync(released, '')
      for (const result of await Promise.all([a.done, b.done]))
        assert.equal(result.code, 0, result.stderr || result.stdout)
    } finally {
      writeFileSync(released, '')
      a.child.kill()
      b.child.kill()
      await Promise.all([a.done, b.done])
    }
  },
)

for (const variant of ['mixed-forward', 'mixed-reverse']) {
  test(
    variant + ' preserves uncertainty alongside a known assertion failure',
    namespace,
    async (t) => {
      const f = setup(t, 'q1', variant)
      f.confirm()
      const child = launch(
        f.run,
        preload(
          f,
          `
      import { DatabaseSync } from 'node:sqlite'
      const prepare = DatabaseSync.prototype.prepare
      DatabaseSync.prototype.prepare = function (sql) {
        const stmt = prepare.call(this, sql)
        if (sql.startsWith('INSERT INTO execution_events')) {
          const run = stmt.run
          stmt.run = function (...args) {
            const event = JSON.parse(args[3])
            if (event.kind === 'commit' && event.paths.includes('src/summary.mjs'))
              throw new Error('injected receipt loss')
            return run.apply(this, args)
          }
        }
        return stmt
      }
    `,
        ),
      )
      const result = await child.done
      assert.equal(result.code, 2, result.stderr || result.stdout)
      const observed = report(JSON.parse(result.stdout))
      assert.ok(observed.events.some((event) => event.kind === 'settle' && !event.passed))
      refusal(observed, 'unknown_result')
      const interrupted = observed.events.filter((event) => event.kind === 'attempt_failure')
      assert.deepEqual(interrupted.map(({ reason }) => reason).sort(), [
        'check_failed',
        'unknown_result',
      ])
      assert.deepEqual(sync(f.run, 2), observed)
    },
  )
}

function finishBarrier(f: ReturnType<typeof setup>, mode?: 'crash' | 'owner') {
  const hit = join(f.root, 'before-finish')
  const release = join(f.root, 'release-finish')
  const expired = join(f.root, 'expired-finish')
  const script = preload(
    f,
    `
    import { DatabaseSync } from 'node:sqlite'
    import { createHash } from 'node:crypto'
    import fs from 'node:fs'
    const now = Date.now
    if (${mode !== 'owner'})
      Date.now = () => now() + (fs.existsSync(${JSON.stringify(expired)}) ? 721000 : 0)
    const prepare = DatabaseSync.prototype.prepare
    const exec = DatabaseSync.prototype.exec
    let aggregate
    let settled = false
    let waiting = true
    DatabaseSync.prototype.prepare = function (sql) {
      const stmt = prepare.call(this, sql)
      if (${mode === 'owner'} && !waiting && sql.startsWith('SELECT sequence,body,hash FROM execution_events')) {
        const all = stmt.all
        stmt.all = function (...args) {
          const [grant, ...events] = all.apply(this, args)
          const body = JSON.parse(grant.body)
          body.owner = '00000000-0000-4000-8000-000000000022'
          grant.body = JSON.stringify(body)
          grant.hash = createHash('sha256').update(grant.body).digest('hex')
          return [grant, ...events]
        }
      }
      if (sql.startsWith('INSERT INTO execution_events')) {
        const run = stmt.run
        stmt.run = function (...args) {
          const event = JSON.parse(args[3])
          const result = run.apply(this, args)
          if (event.kind === 'reserve' && event.role === 'aggregate') aggregate = event.attemptId
          if (event.kind === 'settle' && event.attemptId === aggregate && event.passed) settled = true
          return result
        }
      }
      return stmt
    }
    DatabaseSync.prototype.exec = function (sql) {
      if (settled && waiting && sql === 'BEGIN IMMEDIATE') {
        waiting = false
        fs.writeFileSync(${JSON.stringify(hit)}, '')
        if (${mode === 'crash'}) process.kill(process.pid, 'SIGKILL')
        while (!fs.existsSync(${JSON.stringify(release)}))
          Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20)
      }
      return exec.call(this, sql)
    }
  `,
  )
  return { hit, release, expired, script }
}

for (const mode of ['revision_conflict', 'deadline', 'stopped'] as const) {
  test('finish verifies ' + mode + ' inside the write transaction', namespace, async (t) => {
    const f = setup(t, 'q1')
    f.confirm()
    const barrier = finishBarrier(f)
    const run = launch(f.run, barrier.script)
    try {
      await untilFile(barrier.hit)
      if (mode === 'revision_conflict') sync(revision(f, 2))
      if (mode === 'deadline') writeFileSync(barrier.expired, '')
      if (mode === 'stopped') sync(['plan-run-stop', f.state, ...f.target])
      writeFileSync(barrier.release, '')
      const done = await run.done
      assert.equal(done.code, mode === 'stopped' ? 0 : 2, done.stderr || done.stdout)
      const value = report(JSON.parse(done.stdout))
      refusal(value, mode)
      assert.equal('candidateSha' in value && value.candidateSha, null)
      assert.ok(
        value.events.some((event) => 'passed' in event && event.kind === 'settle' && event.passed),
      )
      assert.deepEqual(sync(f.run, mode === 'stopped' ? 0 : 2), value)
    } finally {
      writeFileSync(barrier.release, '')
      run.child.kill()
      await run.done
    }
  })
}

for (const discordant of [false, true]) {
  test('recovery after durable QA settle, divergent ref = ' + discordant, namespace, async (t) => {
    const f = setup(t, 'q1')
    f.confirm()
    const barrier = finishBarrier(f, 'crash')
    const result = await launch(f.run, barrier.script).done
    assert.equal(result.signal, 'SIGKILL', result.stderr || result.stdout)
    const observed = report(sync(f.status))
    const qa = observed.events.find(
      (event) => event.kind === 'reserve' && event.role === 'aggregate',
    )
    assert.ok(qa?.kind === 'reserve')
    const commit = observed.events.find(
      (event) => event.kind === 'commit' && event.attemptId === qa.attemptId,
    )
    assert.ok(commit?.kind === 'commit')
    if (discordant)
      git(f.work, 'update-ref', 'refs/forgecrade/attempts/' + qa.attemptId, baseSha, commit.sha)
    const recovered = report(
      sync(['plan-run-reconcile', f.state, ...f.target, f.projects], discordant ? 2 : 0),
    )
    assert.equal(recovered.status, discordant ? 'paused' : 'qa_passed')
    refusal(recovered, discordant ? 'unknown_result' : 'completed')
    assert.deepEqual(recovered.events.slice(0, -1), observed.events)
    assert.deepEqual(sync(f.run, discordant ? 2 : 0), recovered)
    f.unchanged()
  })
}

test('the run budget carries author reservations into later planner revisions', namespace, (t) => {
  const f = setup(t, 'q1', 'small-budget')
  f.confirm()
  const done = report(sync(f.run))
  assert.equal(done.status, 'qa_passed')
  assert.equal(
    done.events.filter((event) => event.kind === 'reserve' && event.role === 'author').length,
    3,
  )
  sync(revision(f, 2))
  refusal(sync(revision(f, 3), 2), 'budget')
  assert.deepEqual(sync(f.run), done)
})

test('stop reaps the active bootstrap process before settling', namespace, async (t) => {
  const f = setup(t, 'q1')
  f.confirm()
  const marker = join(f.root, 'active-bootstrap')
  const child = launch(
    f.run,
    preload(
      f,
      `
    import cp from 'node:child_process'
    import fs from 'node:fs'
    import { syncBuiltinESMExports } from 'node:module'
    const command = cp.execFile
    cp.execFile = function (file, args, options, cb) {
      if (file !== '/usr/bin/git' || options.cwd !== ${JSON.stringify(f.work)} || !args.includes('init'))
        return command.call(this, file, args, options, cb)
      const held = command.call(this, '/usr/bin/sleep', ['20'], options, cb)
      fs.writeFileSync(${JSON.stringify(marker)}, String(held.pid))
      return held
    }
    syncBuiltinESMExports()
  `,
    ),
  )
  try {
    await untilFile(marker)
    const pid = Number(readFileSync(marker, 'utf8'))
    assert.ok(pid > 0)
    sync(['plan-run-stop', f.state, ...f.target])
    const result = await child.done
    assert.equal(result.code, 0, result.stderr || result.stdout)
    refusal(JSON.parse(result.stdout), 'stopped')
    assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' })
  } finally {
    child.child.kill()
    await child.done
  }
})

test(
  'finish refuses a lost owner without consuming or replaying the settled candidate',
  namespace,
  async (t) => {
    const f = setup(t, 'q1')
    f.confirm()
    const barrier = finishBarrier(f, 'owner')
    const run = launch(f.run, barrier.script)
    try {
      await untilFile(barrier.hit)
      writeFileSync(barrier.release, '')
      const done = await run.done
      assert.equal(done.code, 2, done.stderr || done.stdout)
      refusal(JSON.parse(done.stdout), 'execution_busy')
      const previous = report(sync(f.status))
      assert.ok(!previous.events.some(({ kind }) => kind === 'finish'))
      const recovered = report(sync(['plan-run-reconcile', f.state, ...f.target, f.projects]))
      assert.equal(recovered.status, 'qa_passed')
      assert.deepEqual(recovered.events.slice(0, -1), previous.events)
    } finally {
      writeFileSync(barrier.release, '')
      run.child.kill()
      await run.done
    }
  },
)
