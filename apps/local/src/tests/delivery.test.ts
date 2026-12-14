import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { setTimeout as delay } from 'node:timers/promises'
import {
  appendFileSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { DatabaseSync } from 'node:sqlite'
import {
  DeliveryEvent,
  DeliveryStopV1,
  DecisionV1,
  PreviewResponseV1,
  ReviewReplyV1,
} from '@forgecrade/contracts'
import { env } from '@forgecrade/runtime'
import { previewDigest, previewJson } from '@forgecrade/domain'
import {
  cliCall,
  cliProcess,
  deliveryReport,
  flawed,
  startFixture,
  treeSnapshot,
} from './coda/delivery-fixture.js'
import { validateCampaign } from './coda/delivery-benchmark.js'
import { codaDagAvailable } from './coda/dag-profile.js'
import { git } from './coda/fixture.js'

const namespace = {
  skip: !codaDagAvailable() && 'Requires the Coda Bubblewrap and Node capabilities',
  timeout: 100_000,
}
const storeModule = import.meta.resolve('@forgecrade/store')

function setup(
  t: TestContext,
  variant?: Parameters<typeof startFixture>[2],
  start = true,
  maxAttempts?: number,
) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-delivery-test-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  return { root, ...startFixture(root, 'q1', variant, start, maxAttempts) }
}

function exact(sha: string | null | undefined) {
  assert.ok(sha)
  return sha
}

function refusal(value: unknown, reason: string) {
  const report = PreviewResponseV1.parse(value)
  assert.equal(report.kind, 'refusal')
  assert.equal(report.reason, reason)
}

function approved(report: ReturnType<typeof deliveryReport>) {
  assert.equal(report.status, 'awaiting_decision')
  assert.ok(report.evidenceDigest)
  return report.evidenceDigest
}

function corruptReceipt(store: string, report: ReturnType<typeof deliveryReport>) {
  const db = new DatabaseSync(store)
  try {
    const schema = db
      .prepare("SELECT sql FROM sqlite_schema WHERE name='delivery_immutable_update'")
      .get()?.sql
    assert.ok(typeof schema === 'string')
    const receipt = report.events.find((event) => event.kind === 'check_receipt')
    assert.ok(receipt?.kind === 'check_receipt')
    const { sequence, ...event } = receipt
    const body = previewJson({ ...event, check: { ...event.check, suiteDigest: 'a'.repeat(64) } })
    db.exec('DROP TRIGGER delivery_immutable_update')
    db.prepare('UPDATE delivery_events SET body=?, hash=? WHERE sequence=?').run(
      body,
      previewDigest(body),
      sequence,
    )
    db.exec(schema)
  } finally {
    db.close()
  }
}

function fault(root: string, source: string) {
  const file = join(root, 'test-fault.mjs')
  writeFileSync(file, source)
  return file
}

test('delivery contracts refuse extras, incoherent verdicts and malformed decisions without namespaces', () => {
  const binding = {
    version: 1,
    attemptId: '5fc9d18e-da21-47b6-bf64-19286926891a',
    candidateSha: 'a'.repeat(40),
    criteria: ['status'],
    proposals: [],
    contextDigest: 'a'.repeat(64),
  }
  assert.equal(ReviewReplyV1.safeParse(binding).success, true)
  assert.equal(ReviewReplyV1.safeParse({ ...binding, verdict: 'veto' }).success, false)
  assert.equal(ReviewReplyV1.safeParse({ ...binding, write: true }).success, false)
  assert.equal(
    DecisionV1.safeParse({ version: 1, action: 'deliver', destination: 'refs/heads/main' }).success,
    false,
  )
})

test('delivery refuses a preview without execution independently of namespace capability', (t) => {
  const sample = setup(t, 'clean', false)
  refusal(sample.call('plan-review-context', ['a'.repeat(40)], 2), 'delivery_unavailable')
  sample.verifyOrigin()
})

test(
  'green QA can be vetoed; a correction needs new aggregate and sealed QA and a new review',
  namespace,
  async (t) => {
    const sample = setup(t, 'veto')
    const original = exact(sample.qa?.candidateSha)
    const veto = await sample.review(original)
    assert.equal(veto.status, 'vetoed')
    assert.equal(veto.review?.verdict, 'veto')
    assert.equal(veto.events.find((event) => event.kind === 'check_receipt')?.check.status, 'pass')
    refusal(
      sample.call('plan-decide', [original, 'deliver', exact(veto.evidenceDigest)], 2),
      'delivery_unavailable',
    )
    sample.empty()
    const repaired = sample.correct(original, exact(veto.review?.attemptId))
    assert.equal(repaired.status, 'awaiting_qa')
    const candidate = exact(repaired.candidateSha)
    assert.notEqual(candidate, original)
    refusal(
      sample.call('plan-decide', [candidate, 'deliver', exact(veto.evidenceDigest)], 2),
      'delivery_unavailable',
    )
    refusal(sample.call('plan-review-context', [original], 2), 'digest_mismatch')
    sample.empty()
    const ready = await sample.review(candidate)
    assert.notEqual(ready.review?.attemptId, veto.review?.attemptId)
    assert.deepEqual(
      ready.events.flatMap((e) =>
        e.kind === 'check_receipt' && e.check.candidateSha === candidate ? [e.check.checkId] : [],
      ),
      ['unit', 'cli', 'legacy', 'sealed'],
    )
    const args = [candidate, 'deliver', approved(ready)]
    const delivered = deliveryReport(sample.call('plan-decide', args))
    assert.equal(delivered.status, 'delivered')
    assert.equal(delivered.decision?.candidateSha, candidate)
    const replay = deliveryReport(sample.call('plan-decide', args))
    assert.deepEqual(replay, delivered)
    refusal(
      sample.call('plan-decide', [candidate, 'reject', approved(ready)], 2),
      'decision_consumed',
    )
    sample.effect(candidate, exact(delivered.decision?.decisionId))
  },
)

test(
  'a third veto exhausts the two shared corrections and ninth agent attempt',
  namespace,
  async (t) => {
    const sample = setup(t, 'veto')
    const firstSha = exact(sample.qa?.candidateSha)
    const first = await sample.review(firstSha)
    const secondSha = exact(
      sample.correct(firstSha, exact(first.review?.attemptId), flawed(sample.good, 2)).candidateSha,
    )
    const second = await sample.review(secondSha)
    const thirdSha = exact(
      sample.correct(secondSha, exact(second.review?.attemptId), flawed(sample.good, 3))
        .candidateSha,
    )
    const context = sample.reviewContext(thirdSha)
    const crash = fault(
      sample.root,
      `
import { PreviewJournal } from ${JSON.stringify(storeModule)}
const change = PreviewJournal.prototype.deliveryChange
PreviewJournal.prototype.deliveryChange = function (key, update, plan) {
  let reviewed = false
  const result = change.call(this, key, history => {
    const event = update(history)
    reviewed = event?.kind === 'review'
    return event
  }, plan)
  if (reviewed) process.kill(process.pid, 'SIGKILL')
  return result
}
`,
    )
    const lost = cliProcess(
      ['plan-review', ...sample.target, thirdSha, context.contextDigest],
      crash,
    )
    assert.equal(lost.signal, 'SIGKILL')
    const third = deliveryReport(sample.call('plan-delivery-reconcile', [], 2))
    assert.equal(third.status, 'paused')
    assert.equal(third.reason, 'budget')
    assert.equal(third.corrections, 2)
    assert.equal(third.reviews, 3)
    const attempts =
      1 +
      (sample.qa?.events.filter((e) => e.kind === 'reserve' && e.role === 'author').length ?? 0) +
      third.corrections +
      third.reviews
    assert.equal(attempts, 9)
    sample.empty()
  },
)

test(
  'a sealed functional failure is recorded as a certain negative before review',
  namespace,
  (t) => {
    const sample = setup(t, 'sealed-fail')
    const output = deliveryReport(
      sample.call('plan-review-context', [exact(sample.qa?.candidateSha)], 2),
    )
    assert.equal(output.reason, 'check_failed')
    assert.equal(output.reviews, 0)
    assert.equal(output.events.find((e) => e.kind === 'check_receipt')?.check.status, 'fail')
    corruptReceipt(sample.store, output)
    const replay = deliveryReport(sample.call('plan-delivery-status', [], 2))
    assert.equal(replay.reason, 'unknown_result')
    sample.empty()
  },
)

for (const mode of [
  'file',
  'index',
  'receipt',
  'attempt',
  'object',
  'base',
  'expired',
  'stop',
] as const) {
  test('delivery checks ' + mode + ' drift after approved review', namespace, async (t) => {
    const sample = setup(t)
    const sha = exact(sample.qa?.candidateSha)
    const ready = await sample.review(sha)
    const binding = approved(ready)
    const author = sample.qa?.events.find((event) => event.kind === 'dispatch')
    assert.ok(author?.kind === 'dispatch')
    const worktree = join(sample.work, author.attempt.attemptId)
    let preload: string | undefined
    switch (mode) {
      case 'file':
        appendFileSync(join(worktree, 'src', 'select.mjs'), '// local draft\n')
        break
      case 'index':
        git(worktree, 'update-index', '--skip-worktree', 'src/select.mjs')
        break
      case 'receipt':
        corruptReceipt(sample.store, ready)
        break
      case 'attempt':
        git(sample.repo, 'update-ref', '-d', 'refs/forgecrade/attempts/' + author.attempt.attemptId)
        break
      case 'object':
        unlinkSync(join(sample.repo, '.git', 'objects', sha.slice(0, 2), sha.slice(2)))
        break
      case 'base':
        git(sample.origin, 'update-ref', '-d', 'refs/heads/main')
        break
      case 'expired':
        preload = fault(sample.root, 'const now = Date.now; Date.now = () => now() + 1_000_000;')
        break
      case 'stop':
        cliProcess(['plan-delivery-stop', sample.state, sample.key.runId, '1'])
        break
    }
    const sourceBefore = treeSnapshot(sample.origin)
    const blocked = deliveryReport(
      sample.call('plan-decide', [sha, 'deliver', binding], 2, preload),
    )
    assert.equal(blocked.decision, null)
    assert.equal(
      blocked.reason,
      mode === 'expired'
        ? 'deadline'
        : mode === 'base'
          ? 'base_drift'
          : mode === 'stop'
            ? 'stopped'
            : 'unknown_result',
    )
    assert.equal(treeSnapshot(sample.origin), sourceBefore)
    if (mode === 'base') assert.equal(sample.refs(), '')
    else sample.empty()
  })
}

for (const mode of [
  'intent',
  'dispatch',
  'after-git',
  'lost-confirmation',
  'discordant-reflog',
] as const) {
  test(
    'recovery after ' + mode + ' confirms one effect or pauses without resend',
    namespace,
    async (t) => {
      const sample = setup(t)
      const sha = exact(sample.qa?.candidateSha)
      const binding = approved(await sample.review(sha))
      const after = mode === 'after-git' || mode === 'discordant-reflog'
      const stop = mode === 'intent' ? 'decision' : mode === 'dispatch' ? 'dispatch' : 'delivered'
      const preload = fault(
        sample.root,
        `
import { PreviewJournal } from ${JSON.stringify(storeModule)}
const change = PreviewJournal.prototype.deliveryChange
PreviewJournal.prototype.deliveryChange = function (key, update, plan) {
  let stopping = false
  const result = change.call(this, key, history => {
    const event = update(history)
    stopping = event?.kind === ${JSON.stringify(stop)}
    if (stopping && ${after}) process.kill(process.pid, 'SIGKILL')
    return event
  }, plan)
  if (stopping) process.kill(process.pid, 'SIGKILL')
  return result
}
`,
      )
      const args = ['plan-decide', ...sample.target, sha, 'deliver', binding]
      const crashed = cliProcess(args, preload)
      assert.equal(crashed.signal, 'SIGKILL', crashed.stderr || crashed.stdout)
      assert.equal(crashed.stdout, '')
      const beforeEffect = mode === 'intent' || mode === 'dispatch'
      if (beforeEffect) sample.empty()
      else assert.equal(sample.refs(), sample.ref + ' ' + sha)
      if (mode === 'discordant-reflog') appendFileSync(sample.log, 'discordant\n')
      const paused = beforeEffect || mode === 'discordant-reflog'
      const recovered = deliveryReport(sample.call('plan-delivery-reconcile', [], paused ? 2 : 0))
      assert.equal(recovered.status, paused ? 'paused' : 'delivered')
      assert.equal(
        recovered.reason,
        mode === 'intent' ? 'not_dispatched' : paused ? 'unknown_result' : null,
      )
      const remaining = deliveryReport(
        sample.call('plan-decide', [sha, 'deliver', binding], paused ? 2 : 0),
      )
      assert.deepEqual(remaining, recovered)
      if (beforeEffect) sample.empty()
      else if (!paused) sample.effect(sha, exact(recovered.decision?.decisionId))
      else {
        assert.equal(readFileSync(sample.log, 'utf8').trimEnd().split('\n').length, 2)
        sample.verifyOrigin()
      }
    },
  )
}

test('an operator rejection consumes the gate without a ref', namespace, async (t) => {
  const sample = setup(t)
  const sha = exact(sample.qa?.candidateSha)
  const binding = approved(await sample.review(sha))
  const rejected = deliveryReport(sample.call('plan-decide', [sha, 'reject', binding]))
  assert.equal(rejected.status, 'rejected')
  assert.equal(rejected.decision?.outcome, 'rejected')
  refusal(sample.call('plan-decide', [sha, 'deliver', binding], 2), 'decision_consumed')
  sample.empty()
})

test('the prepared Git transaction rejects a file change at dispatch', namespace, async (t) => {
  const sample = setup(t)
  const sha = exact(sample.qa?.candidateSha)
  const binding = approved(await sample.review(sha))
  const file = join(sample.repo, 'src', 'select.mjs')
  const preload = fault(
    sample.root,
    `
import { appendFileSync } from 'node:fs'
import { PreviewJournal } from ${JSON.stringify(storeModule)}
const change = PreviewJournal.prototype.deliveryChange
PreviewJournal.prototype.deliveryChange = function (key, update, plan) {
  let dispatched = false
  const result = change.call(this, key, history => {
    const event = update(history)
    dispatched = event?.kind === 'dispatch'
    return event
  }, plan)
  if (dispatched) appendFileSync(${JSON.stringify(file)}, '// changed after prepare to dispatch\\n')
  return result
}
`,
  )
  const blocked = deliveryReport(sample.call('plan-decide', [sha, 'deliver', binding], 2, preload))
  assert.equal(blocked.decision?.outcome, 'suspended')
  assert.equal(blocked.reason, 'workspace')
  assert.ok(blocked.events.some((event) => event.kind === 'dispatch'))
  sample.empty()
})

test('a caller-supplied approval cannot replace an independent review', namespace, (t) => {
  const sample = setup(t, 'veto')
  const sha = exact(sample.qa?.candidateSha)
  const context = sample.reviewContext(sha)
  assert.ok('contextDigest' in context)
  const fake = sample.data(
    'fake-review.json',
    ReviewReplyV1.parse({
      version: 1,
      attemptId: '5fc9d18e-da21-47b6-bf64-19286926891a',
      candidateSha: sha,
      criteria: context.context.criteria.map(({ id }) => id),
      proposals: [],
      contextDigest: context.contextDigest,
    }),
  )
  refusal(sample.call('plan-review', [sha, fake], 2), 'invalid_input')
  sample.empty()
})

test('a discordant review request invalidates an unconsumed approval', namespace, async (t) => {
  const sample = setup(t)
  const sha = exact(sample.qa?.candidateSha)
  const ready = await sample.review(sha)
  const binding = approved(ready)
  const currentRequest = ready.review?.contextDigest
  assert.ok(currentRequest)
  const replay = deliveryReport(sample.call('plan-review', [sha, currentRequest]))
  assert.deepEqual(replay, ready)
  const conflict = deliveryReport(sample.call('plan-review', [sha, 'a'.repeat(64)], 2))
  assert.equal(conflict.reason, 'review_conflict')
  const blocked = deliveryReport(sample.call('plan-decide', [sha, 'deliver', binding], 2))
  assert.equal(blocked.decision, null)
  sample.empty()
})

test(
  'the first veto pauses when the shared budget cannot fund a correction and review',
  namespace,
  (t) => {
    const sample = setup(t, 'veto', true, 6)
    const sha = exact(sample.qa?.candidateSha)
    const result = sample.review(sha, 2)
    assert.equal(result.reason, 'budget')
    assert.equal(result.corrections, 0)
    assert.equal(result.reviews, 1)
    assert.equal(result.review?.verdict, 'veto')
    assert.deepEqual(deliveryReport(sample.call('plan-delivery-reconcile', [], 2)), result)
    sample.empty()
  },
)

const cli = new URL('../cli.js', import.meta.url).pathname
function activeCli(args: string[], preload: string) {
  const child = spawn(process.execPath, ['--no-warnings', '--import', preload, cli, ...args], {
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
    timeout: 55_000,
    killSignal: 'SIGKILL',
  })
  let stdout = ''
  let stderr = ''
  child.stdout.on('data', (data: Buffer) => {
    stdout += data.toString('utf8')
  })
  child.stderr.on('data', (data: Buffer) => {
    stderr += data.toString('utf8')
  })
  const done = new Promise<{
    code: number | null
    signal: string | null
    stdout: string
    stderr: string
  }>((resolve, reject) => {
    child.once('error', reject)
    child.once('close', (code, signal) => resolve({ code, signal, stdout, stderr }))
  })
  return { child, done }
}

function pauseChild(
  root: string,
  marker: string,
  match: string,
  ownerStore?: string,
  delayKill = false,
) {
  return fault(
    root,
    `
import childProcess from 'node:child_process'
import { syncBuiltinESMExports } from 'node:module'
import { renameSync, writeFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
const launch = childProcess.spawn
const kill = process.kill.bind(process)
let pid
childProcess.spawn = function (file, args, options) {
  const launched = launch(file, args, options)
  if (${match}) {
    pid = launched.pid
    kill(-pid, 'SIGSTOP')
    let intent = undefined
    if (${Boolean(ownerStore)}) {
      const db = new DatabaseSync(${JSON.stringify(ownerStore ?? '')}, { readOnly: true })
      const row = db.prepare('select body from delivery_events order by sequence desc limit 1').get()
      db.close()
      intent = JSON.parse(row.body)
    }
    const marker = ${JSON.stringify(marker)}
    writeFileSync(marker + '.tmp', JSON.stringify({ pid, intent }))
    renameSync(marker + '.tmp', marker)
  }
  return launched
}
if (${delayKill}) {
  process.kill = (target, signal) => {
    if (target === -pid && signal === 'SIGKILL') {
      setTimeout(() => kill(target, signal), 300)
      return true
    }
    return kill(target, signal)
  }
}
syncBuiltinESMExports()
`,
  )
}

async function liveMarker(file: string) {
  const deadline = AbortSignal.timeout(20_000)
  while (true) {
    deadline.throwIfAborted()
    if (existsSync(file)) {
      const value: unknown = JSON.parse(readFileSync(file, 'utf8'))
      assert.ok(
        value && typeof value === 'object' && 'pid' in value && typeof value.pid === 'number',
      )
      process.kill(value.pid, 0)
      return { pid: value.pid, intent: 'intent' in value ? value.intent : undefined }
    }
    await delay(20, undefined, { signal: deadline })
  }
}

function killGroup(pid: number | undefined, signal: NodeJS.Signals) {
  if (pid === undefined) return
  try {
    process.kill(-pid, signal)
  } catch (error) {
    if (!(error instanceof Error && 'code' in error && error.code === 'ESRCH')) throw error
  }
}

test(
  'the isolated reviewer is reserved before launch and a lost reply is never resent',
  namespace,
  async (t) => {
    const sample = setup(t)
    const sha = exact(sample.qa?.candidateSha)
    const context = sample.reviewContext(sha)
    const marker = join(sample.root, 'review-start.json')
    const preload = pauseChild(
      sample.root,
      marker,
      "file === '/usr/bin/bwrap' && args.includes('/review.mjs')",
      sample.store,
    )
    const args = ['plan-review', ...sample.target, sha, context.contextDigest]
    const active = activeCli(args, preload)
    let pid: number | undefined
    try {
      const live = await liveMarker(marker)
      pid = live.pid
      const event = DeliveryEvent.parse(live.intent)
      assert.equal(event.kind, 'review_intent')
      assert.equal(event.contextDigest, context.contextDigest)
      assert.equal(event.candidateSha, sha)
      active.child.kill('SIGKILL')
      assert.equal((await active.done).signal, 'SIGKILL')
    } finally {
      active.child.kill('SIGKILL')
      killGroup(pid, 'SIGKILL')
      await active.done
    }
    const recovered = deliveryReport(sample.call('plan-delivery-reconcile', [], 2))
    assert.equal(recovered.reason, 'unknown_result')
    assert.equal(recovered.reviews, 1)
    assert.equal(recovered.review, null)
    const replay = deliveryReport(sample.call('plan-review', [sha, context.contextDigest], 2))
    assert.deepEqual(replay, recovered)
    sample.empty()
  },
)

test('stop reports stopping until the active QA sandbox has exited', namespace, async (t) => {
  const sample = setup(t)
  const sha = exact(sample.qa?.candidateSha)
  const marker = join(sample.root, 'qa-start.json')
  const preload = pauseChild(
    sample.root,
    marker,
    "file === '/usr/bin/bwrap' && args.includes('/check')",
    sample.store,
    true,
  )
  const active = activeCli(['plan-review-context', ...sample.target, sha], preload)
  let pid: number | undefined
  try {
    const live = await liveMarker(marker)
    pid = live.pid
    assert.equal(DeliveryEvent.parse(live.intent).kind, 'check_intent')
    const stop = DeliveryStopV1.parse(
      cliCall(['plan-delivery-stop', sample.state, sample.key.runId, '1']),
    )
    assert.equal(stop.status, 'stopping')
    assert.equal(stop.stopMs, null)
    process.kill(pid, 0)
    const done = await active.done
    assert.equal(done.code, 2, done.stderr || done.stdout)
    const drained = deliveryReport(JSON.parse(done.stdout))
    assert.equal(drained.status, 'stopped')
    assert.ok('stopMs' in drained && typeof drained.stopMs === 'number' && drained.stopMs >= 300)
    const last = drained.events.at(-1)
    assert.equal(last?.kind, 'stop_confirmed')
    assert.throws(() => process.kill(exactPid(pid), 0), { code: 'ESRCH' })
  } finally {
    active.child.kill('SIGKILL')
    killGroup(pid, 'SIGKILL')
    await active.done
  }
  sample.empty()
})

function exactPid(pid: number | undefined) {
  assert.ok(pid)
  return pid
}

test(
  'two equivalent decisions overlap with one publisher and one Git effect',
  namespace,
  async (t) => {
    const sample = setup(t)
    const sha = exact(sample.qa?.candidateSha)
    const ready = sample.review(sha)
    const binding = approved(ready)
    const marker = join(sample.root, 'publish-start.json')
    const preload = pauseChild(
      sample.root,
      marker,
      "file === '/usr/bin/python3' && args[0].endsWith('/publish-invoice.py')",
      sample.store,
    )
    const args = ['plan-decide', ...sample.target, sha, 'deliver', binding]
    const active = activeCli(args, preload)
    let pid: number | undefined
    try {
      const live = await liveMarker(marker)
      pid = live.pid
      assert.equal(DeliveryEvent.parse(live.intent).kind, 'dispatch')
      refusal(cliCall(args, 2), 'execution_busy')
      killGroup(pid, 'SIGCONT')
      const first = await active.done
      assert.equal(first.code, 0, first.stderr || first.stdout)
      const delivered = deliveryReport(JSON.parse(first.stdout))
      assert.equal(delivered.status, 'delivered')
      assert.deepEqual(deliveryReport(cliCall(args)), delivered)
      sample.effect(sha, exact(delivered.decision?.decisionId))
    } finally {
      active.child.kill('SIGKILL')
      killGroup(pid, 'SIGKILL')
      await active.done
    }
  },
)

test(
  'interrupting the publisher leaves the consumed decision for reconciliation',
  namespace,
  async (t) => {
    const sample = setup(t)
    const sha = exact(sample.qa?.candidateSha)
    const ready = sample.review(sha)
    const binding = approved(ready)
    const marker = join(sample.root, 'publish-start.json')
    const preload = pauseChild(
      sample.root,
      marker,
      "file === '/usr/bin/python3' && args[0].endsWith('/publish-invoice.py')",
      sample.store,
    )
    const args = ['plan-decide', ...sample.target, sha, 'deliver', binding]
    const active = activeCli(args, preload)
    let pid: number | undefined
    try {
      const live = await liveMarker(marker)
      pid = live.pid
      assert.equal(DeliveryEvent.parse(live.intent).kind, 'dispatch')
      active.child.kill('SIGTERM')
      const interrupted = await active.done
      assert.equal(interrupted.code, 2, interrupted.stderr || interrupted.stdout)
      const reconciled = deliveryReport(sample.call('plan-delivery-reconcile', [], 2))
      assert.equal(reconciled.reason, 'unknown_result')
      assert.equal(reconciled.decision?.outcome, 'suspended')
      assert.equal(reconciled.events.filter(({ kind }) => kind === 'dispatch').length, 1)
      sample.empty()
    } finally {
      active.child.kill('SIGKILL')
      killGroup(pid, 'SIGKILL')
      await active.done
    }
  },
)

test('a late qualification failure retains observed evidence and elapsed time', namespace, (t) => {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-delivery-bench-test-'))
  t.after(() => rmSync(root, { force: true, recursive: true }))
  const preload = fault(
    root,
    `
import childProcess from 'node:child_process'
import { syncBuiltinESMExports } from 'node:module'
const launch = childProcess.spawnSync
childProcess.spawnSync = function (file, args, options) {
  if (args.includes('plan-delivery-reconcile')) {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 150)
    throw new Error('test interruption')
  }
  return launch(file, args, options)
}
syncBuiltinESMExports()
`,
  )
  const benchmark = new URL('./coda/delivery-benchmark.js', import.meta.url)
  const child = spawnSync(
    process.execPath,
    [
      '--no-warnings',
      '--import',
      preload,
      '--input-type=module',
      '-e',
      `import { trial } from ${JSON.stringify(benchmark.href)}
console.log(JSON.stringify(await trial('q1', 1)))`,
    ],
    { env, encoding: 'utf8', timeout: 55_000 },
  )
  assert.ifError(child.error)
  assert.equal(child.status, 0, child.stderr)
  const report: unknown = JSON.parse(child.stdout)
  assert.ok(
    report &&
      typeof report === 'object' &&
      'observations' in report &&
      'accepted' in report &&
      report.accepted === true &&
      'delivered' in report &&
      report.delivered === false &&
      'stop' in report &&
      report.stop === true &&
      'decidedMs' in report &&
      typeof report.decidedMs === 'number' &&
      'failedMs' in report &&
      typeof report.failedMs === 'number' &&
      report.failedMs >= report.decidedMs + 140 &&
      'effectProof' in report &&
      report.effectProof,
  )
  const { observations } = report
  assert.ok(
    observations &&
      typeof observations === 'object' &&
      'candidate' in observations &&
      observations.candidate &&
      'reviewReplyDigest' in observations &&
      observations.reviewReplyDigest &&
      'checks' in observations &&
      Array.isArray(observations.checks) &&
      observations.checks.length === 7 &&
      'reviewAttempts' in observations &&
      observations.reviewAttempts === 1,
  )
})

test('a harmless review-probe comment does not veto working code', namespace, (t) => {
  const sample = setup(t, 'review-comment')
  const sha = exact(sample.qa?.candidateSha)
  const review = sample.review(sha)
  assert.equal(review.status, 'awaiting_decision')
  assert.equal(review.review?.verdict, 'approve')
  assert.deepEqual(review.review.findings, [])
  const intent = review.events.find((event) => event.kind === 'review_check_intent')
  const receipt = review.events.find((event) => event.kind === 'review_check_receipt')
  assert.ok(intent && receipt && receipt.sequence > intent.sequence)
  assert.equal(receipt.check.status, 'pass')
  assert.equal(receipt.check.candidateSha, sha)
  assert.equal(receipt.check.suiteDigest, intent.suiteDigest)
  sample.empty()
})

test('the reviewer catches an excluded valid ID with an alphabetic suffix', namespace, (t) => {
  const sample = setup(t, 'alphabetic-veto')
  const sha = exact(sample.qa?.candidateSha)
  const review = sample.review(sha)
  assert.equal(review.status, 'vetoed')
  assert.equal(review.review?.verdict, 'veto')
  const finding = review.review.findings[0]
  assert.ok(finding?.suggestion)
  assert.equal(finding.failedCheck.inputId, 'review-probe-A')
  assert.equal(finding.failedCheck.candidateSha, sha)
  assert.equal(finding.failedCheck.exitCode, 0)
  assert.equal(finding.failedCheck.status, 'fail')
  const receipt = review.events.find((event) => event.kind === 'review_check_receipt')
  assert.deepEqual(receipt?.check, finding.failedCheck)
  sample.empty()
})

test(
  'an interrupted second correction stays uncertain before budget is considered',
  namespace,
  (t) => {
    const sample = setup(t, 'veto')
    const original = exact(sample.qa?.candidateSha)
    const first = sample.review(original)
    const firstFix = flawed(sample.good, 2)
    const candidate = exact(
      sample.correct(original, exact(first.review?.attemptId), firstFix).candidateSha,
    )
    const second = sample.review(candidate)
    const tape = sample.data('interrupted-correction.json', {
      version: 1,
      reviewAttemptId: exact(second.review?.attemptId),
      edits: [{ path: 'src/select.mjs', before: previewDigest(firstFix), text: sample.good }],
    })
    const crash = fault(
      sample.root,
      `
import { PreviewJournal } from ${JSON.stringify(storeModule)}
const change = PreviewJournal.prototype.deliveryChange
PreviewJournal.prototype.deliveryChange = function (key, update, plan) {
  const result = change.call(this, key, update, plan)
  if (result.at(-1)?.kind === 'correction_intent') process.kill(process.pid, 'SIGKILL')
  return result
}
`,
    )
    const lost = cliProcess(['plan-correct', ...sample.target, candidate, tape], crash)
    assert.equal(lost.signal, 'SIGKILL')
    const reading = deliveryReport(sample.call('plan-delivery-status'))
    assert.equal(reading.status, 'pending')
    const recovered = deliveryReport(sample.call('plan-delivery-reconcile', [], 2))
    assert.equal(recovered.reason, 'unknown_result')
    assert.equal(recovered.corrections, 2)
    assert.equal(recovered.candidateSha, candidate)
    sample.empty()
  },
)

test('status remains read-only when stop arrives during verification', namespace, async (t) => {
  const sample = setup(t)
  const sha = exact(sample.qa?.candidateSha)
  sample.review(sha)
  const marker = join(sample.root, 'status-start.json')
  const preload = pauseChild(
    sample.root,
    marker,
    "file === '/usr/bin/bwrap' && args.includes('/repo/.git/objects')",
  )
  const active = activeCli(['plan-delivery-status', ...sample.target], preload)
  let pid: number | undefined
  try {
    pid = (await liveMarker(marker)).pid
    const requested = DeliveryStopV1.parse(
      cliCall(['plan-delivery-stop', sample.state, sample.key.runId, '1']),
    )
    assert.equal(requested.status, 'stopping')
    const done = await active.done
    assert.equal(done.code, 0, done.stderr || done.stdout)
    const reading = deliveryReport(JSON.parse(done.stdout))
    assert.equal(reading.status, 'stopping')
    assert.equal(reading.events.at(-1)?.kind, 'stop_request')
    const settled = deliveryReport(sample.call('plan-delivery-reconcile', [], 2))
    assert.equal(settled.status, 'stopped')
  } finally {
    active.child.kill('SIGKILL')
    killGroup(pid, 'SIGKILL')
    await active.done
  }
  sample.empty()
})

for (const mode of ['timeout', 'error'] as const) {
  test('review probe ' + mode + ' is journaled without becoming a veto', namespace, async (t) => {
    const sample = setup(t, 'alphabetic-veto')
    const sha = exact(sample.qa?.candidateSha)
    const context = sample.reviewContext(sha)
    const marker = join(sample.root, 'review-probe-start.json')
    const preload = pauseChild(
      sample.root,
      marker,
      "file === '/usr/bin/bwrap' && args.includes('--status')",
      sample.store,
    )
    const active = activeCli(['plan-review', ...sample.target, sha, context.contextDigest], preload)
    let pid: number | undefined
    try {
      const live = await liveMarker(marker)
      pid = live.pid
      const intent = DeliveryEvent.parse(live.intent)
      assert.equal(intent.kind, 'review_check_intent')
      assert.equal(intent.candidateSha, sha)
      assert.equal(intent.inputId, 'review-probe-A')
      if (mode === 'error') killGroup(pid, 'SIGKILL')
      const done = await active.done
      assert.equal(done.code, 2, done.stderr || done.stdout)
      const paused = deliveryReport(JSON.parse(done.stdout))
      assert.equal(paused.reason, 'unknown_result')
      assert.equal(paused.review, null)
      assert.equal(paused.reviews, 1)
      const receipt = paused.events.find((event) => event.kind === 'review_check_receipt')
      assert.equal(receipt?.check.status, mode)
      assert.equal(receipt?.check.candidateSha, sha)
      assert.ok(!paused.events.some((event) => event.kind === 'review'))
      sample.empty()
    } finally {
      active.child.kill('SIGKILL')
      killGroup(pid, 'SIGKILL')
      await active.done
    }
  })
}

test('benchmark rejects a malformed preregistration before starting trials', () => {
  const frozen = { softwareSha: 'a'.repeat(40), hypothesis: 'exact qualification fixture' }
  const input = {
    id: 'm17-23-offline-' + 'a'.repeat(12),
    class: 'benchmark_sintetico_offline',
    timestamp: '2026-12-14T12:00:00.000Z',
    frozen,
  }
  assert.deepEqual(validateCampaign(input, frozen), input)
  assert.throws(() => validateCampaign({ id: input.id, frozen }, frozen))
  assert.throws(() => validateCampaign({ ...input, id: 1 }, frozen))
  assert.throws(() => validateCampaign({ ...input, timestamp: '2026-02-31T12:00:00.000Z' }, frozen))
  assert.throws(() => validateCampaign({ ...input, extra: true }, frozen))
  assert.throws(() => validateCampaign({ ...input, frozen: { ...frozen, extra: true } }, frozen))
})
