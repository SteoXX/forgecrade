import assert from 'node:assert/strict'
import {
  appendFileSync,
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
import { DecisionV1, PreviewResponseV1, ReviewReplyV1 } from '@forgecrade/contracts'
import { previewDigest, previewJson } from '@forgecrade/domain'
import {
  cliProcess,
  deliveryReport,
  flawed,
  reviewFile,
  startFixture,
  treeSnapshot,
} from './coda/delivery-fixture.js'
import { codaDagAvailable } from './coda/dag-profile.js'
import { git } from './coda/fixture.js'

const namespace = {
  skip: !codaDagAvailable() && 'Requires the Coda Bubblewrap and Node capabilities',
  timeout: 100_000,
}
const storeModule = import.meta.resolve('@forgecrade/store')

function setup(t: TestContext, variant?: Parameters<typeof startFixture>[2], start = true) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-delivery-test-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  return { root, ...startFixture(root, 'q1', variant, start) }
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
  const binding = { version: 1, verdict: 'approve', contextDigest: 'a'.repeat(64), findings: [] }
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
    const file = sample.data('review.json', await reviewFile(previewJson(context)))
    const third = deliveryReport(sample.call('plan-review', [thirdSha, file], 2))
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
