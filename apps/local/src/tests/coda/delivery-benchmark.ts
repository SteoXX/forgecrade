import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { z } from 'zod'
import { PreviewJournal } from '@forgecrade/store'
import { previewDigest, previewJson } from '@forgecrade/domain'
import { deliveryReport, startFixture } from './delivery-fixture.js'
import { codaDagAvailable, codaInputs } from './dag-profile.js'
import { git, type CaseId } from './fixture.js'
import { aggregate, diffSize } from './measure.js'
import { manifest } from './oracle.js'

const order: CaseId[] = ['q1', 'q1', 'q1', 'q2', 'q2', 'q2']
const roots = [
  'apps/local/dist',
  'packages/contracts/dist',
  'packages/domain/dist',
  'packages/runtime/dist',
  'packages/store/dist',
]
const launcher = roots.flatMap((root) =>
  readdirSync(root, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith('.js'))
    .map((entry) => join(entry.parentPath, entry.name)),
)
launcher.push('scripts/publish-invoice.py')

function sha256(paths: string[]) {
  return previewDigest(
    previewJson(
      paths
        .slice()
        .sort()
        .map((path) => [path, previewDigest(readFileSync(path))]),
    ),
  )
}

function freeze() {
  const cases = (['q1', 'q2'] as const).map((id) => {
    const fixture = manifest(id)
    const input = codaInputs(id, 'Coda', { runId: 'offline-' + id, revision: 1 })
    return {
      id,
      ...fixture.case,
      visible: fixture.suite.suites.visible,
      sealed: fixture.suite.suites.sealed,
      inputDigest: previewDigest(previewJson(input)),
      limits: input.manifest.limits,
    }
  })
  return {
    version: 1,
    softwareSha: git('.', 'rev-parse', 'HEAD'),
    executableDigest: sha256(launcher),
    templateDigest: sha256([
      'apps/local/dist/tests/coda/dag-fixture.js',
      'apps/local/dist/tests/coda/dag-profile.js',
      'apps/local/dist/tests/coda/review-peer.js',
      'apps/local/dist/tests/coda/reviewer.js',
      'apps/local/dist/tests/coda/delivery-fixture.js',
    ]),
    suiteCodeDigest: sha256([
      'apps/local/dist/tests/coda/oracle.js',
      'apps/local/dist/tests/coda/review-probe.js',
      'apps/local/dist/tests/coda/fixture.js',
    ]),
    host: {
      platform: process.platform,
      arch: process.arch,
      node: process.version,
      pnpm: execFileSync('pnpm', ['--version'], { encoding: 'utf8' }).trim(),
      git: git('.', '--version'),
      capability: codaDagAvailable(),
    },
    cases,
    order,
    methods: [
      'plan-preview-context',
      'plan-preview',
      'plan-preview-confirm',
      'plan-run',
      'plan-review-context',
      'plan-review',
      'plan-decide',
      'plan-delivery-reconcile',
    ],
    cache:
      'Fresh Git and SQLite for each trial. OS cache left in place. Offline dependencies already installed.',
    hypothesis:
      'Six candidates accepted by sealed QA and six exactly-once deliveries on the same frozen implementation.',
    metric: 'Accepted SHA and one private ref with one matching reflog entry per scheduled trial.',
    analysis:
      'Report every scheduled trial. Aggregate observed wall time over all starts per accepted candidate and per completed delivery.',
    stop: 'Stop on unavailable isolation, changed executable, or an uncertain Git effect. Keep incomplete trials and do not replace them.',
    exclusions:
      'No exclusions. Functional failures are counted. Stop conditions leave unstarted trials visible.',
  }
}

const campaignClass = 'benchmark_sintetico_offline'
const campaignId = (softwareSha: string) => 'm17-23-offline-' + softwareSha.slice(0, 12)
export function validateCampaign(value: unknown, frozen: { softwareSha: string }) {
  const prescription = z
    .strictObject({
      id: z.literal(campaignId(frozen.softwareSha)),
      class: z.literal(campaignClass),
      timestamp: z.iso.datetime({ precision: 3 }),
      frozen: z.unknown(),
    })
    .parse(value)
  assert.equal(previewJson(prescription), previewJson(value))
  assert.equal(previewJson(prescription.frozen), previewJson(frozen))
  return prescription
}

function partialEvidence(root: string, id: CaseId) {
  const store = join(root, 'state', 'preview.sqlite')
  if (!existsSync(store)) return null
  let journal: PreviewJournal | undefined
  try {
    journal = new PreviewJournal(store, 'read')
    const key = { runId: 'offline-' + id, revision: 1 }
    const preview = journal.lookup(key)
    const qa = journal.execution(key)
    const delivery = journal.delivery(key)
    const recent = [...delivery].reverse()
    const lastReview = recent.find((event) => event.kind === 'review')
    const lastDecision = recent.find((event) => event.kind === 'decision')
    const lastCorrection = recent.find((event) => event.kind === 'corrected')
    const finish = qa.at(-1)
    return {
      planDigest: preview?.outcome?.kind === 'proposal' ? preview.outcome.planDigest : null,
      candidate:
        lastCorrection?.kind === 'corrected'
          ? lastCorrection.sha
          : finish?.kind === 'finish'
            ? finish.candidate
            : null,
      base: preview?.intent.context.case.baseSha ?? null,
      qaGate: qa.map(({ kind, at }, index) => ({ kind, at, sequence: index + 1 })),
      deliveryGate: delivery.map(({ kind, at }, index) => ({ kind, at, sequence: index + 1 })),
      checks: [...qa, ...delivery].flatMap((event) =>
        event.kind === 'check_receipt' ? [{ ...event.check, attemptId: event.attemptId }] : [],
      ),
      authoredContexts: qa.flatMap((event) =>
        event.kind === 'dispatch' ? [event.attempt.contextDigest] : [],
      ),
      reviewProbes: delivery.flatMap((event) =>
        event.kind === 'review_check_receipt' ? [event.check] : [],
      ),
      reviewerDigest: lastReview?.kind === 'review' ? lastReview.review.reviewerDigest : null,
      reviewContextDigest: lastReview?.kind === 'review' ? lastReview.review.contextDigest : null,
      reviewReplyDigest: lastReview?.kind === 'review' ? lastReview.review.replyDigest : null,
      evidenceDigest: lastDecision?.kind === 'decision' ? lastDecision.intent.evidenceDigest : null,
      authorAttempts: qa.filter((event) => event.kind === 'reserve' && event.role === 'author')
        .length,
      reviewAttempts: delivery.filter((event) => event.kind === 'review_intent').length,
      corrections: delivery.filter((event) => event.kind === 'correction_intent').length,
      decisions: delivery.filter((event) => event.kind === 'decision').length,
    }
  } catch {
    // Invalid journal contents are not evidence. Keep observations already
    // retained from earlier validated CLI responses.
    return null
  } finally {
    journal?.close()
  }
}

export async function trial(id: CaseId, index: number) {
  const start = performance.now()
  let preparedAt = start
  let accepted = false
  let judgedMs: number | null = null
  let decidedMs: number | null = null
  let stage = 'prepare'
  let observed: NonNullable<ReturnType<typeof partialEvidence>> | null = null
  let effectProof: { ref: string; reflogDigest: string } | null = null
  let originalDigest: string | null = null
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-delivery-bench-'))
  try {
    stage = 'preview_and_qa'
    const sample = startFixture(root, id)
    preparedAt = sample.preparedAt
    originalDigest = sample.verifyOrigin()
    observed = partialEvidence(root, id)
    const qa = sample.qa
    const candidate = qa?.candidateSha
    assert.ok(qa && candidate)
    stage = 'sealed_qa_and_review'
    const ready = sample.review(candidate)
    observed = partialEvidence(root, id) ?? observed
    accepted =
      ready.status === 'awaiting_decision' &&
      ready.review?.verdict === 'approve' &&
      ready.review.candidateSha === candidate &&
      ready.events.some(
        (event) =>
          event.kind === 'check_receipt' &&
          event.check.candidateSha === candidate &&
          event.check.checkId === 'sealed' &&
          event.check.status === 'pass',
      )

    judgedMs = Math.round(performance.now() - preparedAt)
    assert.equal(ready.status, 'awaiting_decision')
    assert.ok(ready.evidenceDigest)
    stage = 'decision_and_effect'
    const result = deliveryReport(
      sample.call('plan-decide', [candidate, 'deliver', ready.evidenceDigest]),
    )
    observed = partialEvidence(root, id) ?? observed
    assert.equal(result.status, 'delivered')
    assert.ok(result.decision && result.review)
    decidedMs = Math.round(performance.now() - preparedAt)
    effectProof = sample.effect(candidate, result.decision.decisionId)
    stage = 'effect_replay'
    const replay = deliveryReport(sample.call('plan-delivery-reconcile'))
    assert.deepEqual(replay, result)
    sample.verifyOrigin()
    const counts = qa.events.filter(({ kind }) => kind === 'dispatch').length
    const checks = [...qa.events, ...result.events].flatMap((event) =>
      event.kind === 'check_receipt'
        ? [{ ...event.check, sequence: event.sequence, attemptId: event.attemptId }]
        : [],
    )
    const authoredContexts = qa.events.flatMap((event) =>
      event.kind === 'dispatch' ? [event.attempt.contextDigest] : [],
    )
    return {
      index,
      id,
      started: true,
      accepted,
      delivered: true as const,
      reason: null,
      stop: false,
      prepMs: Math.round(preparedAt - start),
      judgedMs,
      decidedMs,
      wallMs: Math.round(performance.now() - start),
      operatorMs: null,
      interventions: 0,
      tokens: null,
      costMicros: null,
      providerCalls: 0,
      candidate,
      base: result.decision.baseSha,
      planDigest: result.planDigest,
      evidenceDigest: result.evidenceDigest,
      diffDigest: result.decision.diffDigest,
      reviewContextDigest: result.review.contextDigest,
      authoredContexts,
      originalDigest: sample.original,
      ...effectProof,
      reviewProbes: result.events.flatMap((event) =>
        event.kind === 'review_check_receipt' ? [event.check] : [],
      ),
      reviewerDigest: result.review.reviewerDigest,
      reviewReplyDigest: result.review.replyDigest,
      refCount: 1,
      reflogCount: 1,
      authorAttempts: counts,
      plannerAttempts: 1,
      reviewAttempts: result.reviews,
      corrections: result.corrections,
      decisions: 1,
      questions: 0,
      checks,
      diff: diffSize(sample.repo, result.decision.baseSha, candidate),
      qaGate: qa.events.map(({ sequence, kind, at }) => ({ sequence, kind, at })),
      deliveryGate: result.events.map(({ sequence, kind, at }) => ({ sequence, kind, at })),
    }
  } catch {
    const failedMs = Math.round(performance.now() - preparedAt)
    return {
      failedMs,
      observations: partialEvidence(root, id) ?? observed,
      effectProof,
      originalDigest,
      index,
      id,
      started: true,
      accepted,
      delivered: false as const,
      reason: stage,
      stop: stage === 'decision_and_effect' || stage === 'effect_replay',
      prepMs: Math.round(preparedAt - start),
      judgedMs,
      decidedMs,
      wallMs: Math.round(performance.now() - start),
      operatorMs: null,
      interventions: 0,
      tokens: null,
      costMicros: null,
      providerCalls: 0,
    }
  } finally {
    rmSync(root, { force: true, recursive: true })
  }
}

async function main() {
  const [mode, manifestPath] = process.argv.slice(2)
  assert.equal(git('.', 'status', '--porcelain'), '')
  const frozen = freeze()
  assert.ok(frozen.host.capability, 'Requires the Coda Bubblewrap and Node capabilities')
  if (mode === 'freeze' && process.argv.length === 3) {
    process.stdout.write(
      previewJson({
        id: campaignId(frozen.softwareSha),
        class: campaignClass,
        timestamp: new Date().toISOString(),
        frozen,
      }) + '\n',
    )
  } else {
    assert.equal(mode, 'run')
    assert.ok(manifestPath && process.argv.length === 4)
    const bytes = readFileSync(manifestPath)
    const prescription = validateCampaign(JSON.parse(bytes.toString('utf8')), frozen)
    const manifestDigest = previewDigest(bytes)

    const trials: Awaited<ReturnType<typeof trial>>[] = []
    let stopped: string | null = null
    for (const [index, id] of order.entries()) {
      if (
        sha256(launcher) !== frozen.executableDigest ||
        manifestDigest !== previewDigest(readFileSync(manifestPath))
      ) {
        stopped = 'campaign_drift'
        break
      }
      if (!codaDagAvailable()) {
        stopped = 'isolation_unavailable'
        break
      }
      const record = await trial(id, index + 1)
      trials.push(record)
      if (record.stop) {
        stopped = 'effect_uncertain'
        break
      }
    }
    if (
      sha256(launcher) !== frozen.executableDigest ||
      manifestDigest !== previewDigest(readFileSync(manifestPath))
    )
      stopped = 'campaign_drift'
    const summary = (['q1', 'q2'] as const).map((id) => {
      const rows = trials.filter((row) => row.id === id)
      return {
        id,
        scheduled: 3,
        notStarted: 3 - rows.length,
        accepted: aggregate(rows.map((row) => ({ ...row, wallMs: row.judgedMs ?? row.wallMs }))),
        delivered: aggregate(
          rows.map((row) => ({
            ...row,
            accepted: row.delivered,
            wallMs: row.delivered ? (row.decidedMs ?? row.wallMs) : row.failedMs,
          })),
        ),
      }
    })
    // Ratios and medians may be fractional. Only the frozen v1 input uses integer-only JSON.
    process.stdout.write(
      JSON.stringify({ id: prescription.id, manifestDigest, stopped, summary, trials }) + '\n',
    )
    if (stopped || trials.filter(({ delivered }) => delivered).length !== order.length)
      process.exitCode = 2
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main()
