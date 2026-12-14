import type {
  CheckV1,
  DecisionIntentV1,
  DecisionV1,
  DeliveryEvent,
  DeliveryReason,
  ExecutionEvent,
  PlanV1,
  PreviewIntentV1,
  PreviewKey,
  ReviewV1,
  ReviewProbeReceiptV1,
} from '@forgecrade/contracts'
import { previewDigest, previewJson } from './preview.js'

export const deliveryRef = (key: PreviewKey) =>
  'refs/forgecrade/delivery/' + previewDigest(previewJson(key))

function requireEvidence(condition: unknown): asserts condition {
  if (!condition) throw new Error('Invalid delivery history')
}

type Candidate = {
  attemptId: string
  sha: string
  checks: CheckV1[]
  remaining: string[]
}

export function evidenceDigest(candidate: Candidate, review: ReviewV1) {
  return previewDigest(previewJson({ checks: candidate.checks, review }))
}

export function validateDelivery(
  events: DeliveryEvent[],
  execution: ExecutionEvent[],
  plan: PlanV1,
  intent: PreviewIntentV1,
) {
  const grant = execution[0]
  const finish = execution.at(-1)
  const qa = execution.find((event) => event.kind === 'reserve' && event.role === 'aggregate')
  requireEvidence(
    grant?.kind === 'authorize' &&
      finish?.kind === 'finish' &&
      finish.reason === 'completed' &&
      finish.candidate &&
      finish.at < grant.expiresAt &&
      qa?.kind === 'reserve',
  )
  requireEvidence(!grant.aggregateChecks.includes('sealed'))
  const key = { runId: plan.runId, revision: plan.revision }
  const candidate: Candidate = {
    attemptId: qa.attemptId,
    sha: finish.candidate,
    checks: execution.flatMap((event) =>
      event.kind === 'check_receipt' && event.attemptId === qa.attemptId ? [event.check] : [],
    ),
    remaining: ['sealed'],
  }
  const used = new Set(
    execution.flatMap((event) => (event.kind === 'reserve' ? [event.attemptId] : [])),
  )
  const allowed = new Set(plan.nodes.flatMap(({ writes }) => writes))
  const criteria = intent.context.criteria.map(({ id }) => id)
  let pendingCheck: string | undefined
  let pendingReview: Extract<DeliveryEvent, { kind: 'review_intent' }> | undefined
  let pendingProbe: Extract<DeliveryEvent, { kind: 'review_check_intent' }> | undefined
  const probes: ReviewProbeReceiptV1[] = []
  let correction: Extract<DeliveryEvent, { kind: 'correction_intent' }> | undefined
  let review: ReviewV1 | undefined
  let reviewDiff: string | undefined
  let fixes = 0
  let reviews = 0
  let decision: DecisionV1 | undefined
  let dispatched = false
  let halt: { reason: DeliveryReason } | undefined
  let stopRequestedAt: number | undefined
  let stopMs: number | undefined

  let previous = finish.at
  const reserve = (id: string) => {
    requireEvidence(!used.has(id))
    used.add(id)
  }
  for (const event of events) {
    requireEvidence(
      !halt &&
        decision?.outcome !== 'delivered' &&
        decision?.outcome !== 'rejected' &&
        event.at >= previous,
    )
    previous = event.at
    const stopping = event.kind === 'stop_request' || event.kind === 'stop_confirmed'
    const terminal = event.kind === 'halt' || event.kind === 'delivered'
    if (!terminal && !stopping) {
      requireEvidence(stopRequestedAt === undefined && event.at < grant.expiresAt)
    }
    if (decision) requireEvidence(['dispatch', 'delivered', 'halt'].includes(event.kind))
    if (pendingCheck) requireEvidence(event.kind === 'check_receipt' || terminal || stopping)
    if (pendingReview)
      requireEvidence(
        event.kind === 'review' ||
          event.kind === 'review_check_intent' ||
          event.kind === 'review_check_receipt' ||
          terminal ||
          stopping,
      )
    if (pendingProbe) requireEvidence(event.kind === 'review_check_receipt' || terminal || stopping)
    if (correction) requireEvidence(event.kind === 'corrected' || terminal || stopping)
    switch (event.kind) {
      case 'check_intent':
        requireEvidence(
          !review &&
            candidate.checks.every(({ status }) => status === 'pass') &&
            event.sha === candidate.sha &&
            event.attemptId === candidate.attemptId &&
            candidate.remaining[0] === event.checkId,
        )
        pendingCheck = event.checkId
        break
      case 'check_receipt':
        requireEvidence(
          pendingCheck === event.check.checkId &&
            event.attemptId === candidate.attemptId &&
            event.check.candidateSha === candidate.sha &&
            event.check.caseId === plan.case.caseId,
        )
        candidate.checks.push(event.check)
        candidate.remaining.shift()
        pendingCheck = undefined
        break
      case 'review_intent':
        requireEvidence(
          !review &&
            event.candidateSha === candidate.sha &&
            !candidate.remaining.length &&
            candidate.checks.every(({ status }) => status === 'pass'),
        )
        reserve(event.attemptId)
        reviews++
        pendingReview = event
        probes.length = 0
        break
      case 'review_check_intent':
        requireEvidence(
          pendingReview?.attemptId === event.attemptId &&
            pendingReview.candidateSha === event.candidateSha &&
            probes.length < 4 &&
            probes.every((check) => check.status === 'pass' || check.status === 'fail') &&
            probes.every((check) => check.proposalDigest !== event.proposalDigest),
        )
        pendingProbe = event
        break
      case 'review_check_receipt': {
        const { check } = event
        requireEvidence(
          pendingProbe?.attemptId === check.attemptId &&
            pendingProbe.candidateSha === check.candidateSha &&
            pendingProbe.inputId === check.inputId &&
            pendingProbe.suiteDigest === check.suiteDigest &&
            pendingProbe.proposalDigest === check.proposalDigest,
        )
        probes.push(check)
        pendingProbe = undefined
        break
      }
      case 'review': {
        requireEvidence(
          pendingReview &&
            event.review.attemptId === pendingReview.attemptId &&
            event.review.contextDigest === pendingReview.contextDigest &&
            event.review.reviewerDigest === pendingReview.reviewerDigest &&
            event.review.candidateSha === candidate.sha &&
            event.review.runId === key.runId &&
            event.review.revision === key.revision &&
            previewJson(event.review.criteria) === previewJson(criteria) &&
            event.review.proposals.every(
              (probe) => allowed.has(probe.path) && criteria.includes(probe.criterion),
            ),
        )
        const {
          version,
          attemptId,
          contextDigest,
          candidateSha,
          criteria: covered,
          proposals,
          findings,
        } = event.review
        requireEvidence(
          event.review.replyDigest ===
            previewDigest(
              previewJson({
                version,
                attemptId,
                contextDigest,
                candidateSha,
                criteria: covered,
                proposals,
              }),
            ),
        )
        requireEvidence(probes.length === proposals.length)
        const verified = proposals.flatMap((proposal, index) => {
          const check = probes[index]
          requireEvidence(
            check &&
              (check.status === 'pass' || check.status === 'fail') &&
              check.inputId === proposal.inputId &&
              check.proposalDigest === previewDigest(previewJson(proposal)),
          )
          return check.status === 'fail' ? [{ ...proposal, failedCheck: check }] : []
        })
        requireEvidence(previewJson(findings) === previewJson(verified))
        review = event.review
        reviewDiff = pendingReview.diffDigest
        pendingReview = undefined
        break
      }
      case 'correction_intent':
        requireEvidence(
          review?.verdict === 'veto' &&
            event.reviewAttemptId === review.attemptId &&
            ++fixes <= plan.limits.maxCorrections &&
            event.attempt.nodeId === 'correction' &&
            event.attempt.runId === key.runId &&
            event.attempt.revision === key.revision &&
            event.attempt.inputSha === candidate.sha &&
            previewJson(event.attempt.parentShas) === previewJson([candidate.sha]) &&
            event.attempt.contextDigest === previewDigest(previewJson(review)),
        )
        reserve(event.attempt.attemptId)
        correction = event
        break
      case 'corrected':
        requireEvidence(
          correction &&
            review &&
            event.attemptId === correction.attempt.attemptId &&
            event.sha !== candidate.sha &&
            previewJson(event.paths) ===
              previewJson([...new Set(review.findings.map(({ path }) => path))].sort()),
        )
        candidate.attemptId = event.attemptId
        candidate.sha = event.sha
        candidate.checks = []
        candidate.remaining = [...grant.aggregateChecks, 'sealed']
        correction = undefined
        review = undefined
        reviewDiff = undefined
        break
      case 'decision': {
        const d: DecisionIntentV1 = event.intent
        requireEvidence(
          !decision &&
            review?.verdict === 'approve' &&
            d.reviewAttemptId === review.attemptId &&
            d.runId === key.runId &&
            d.revision === key.revision &&
            d.baseSha === plan.case.baseSha &&
            d.planDigest === grant.planDigest &&
            d.operatorDigest === grant.operatorDigest &&
            d.attemptId === candidate.attemptId &&
            d.candidateSha === candidate.sha &&
            d.diffDigest === reviewDiff &&
            d.evidenceDigest === evidenceDigest(candidate, review) &&
            d.project === intent.project &&
            d.destination === deliveryRef(key) &&
            d.expiresAt === grant.expiresAt,
        )
        decision = {
          ...d,
          consumedAt: event.at,
          outcome: d.action === 'reject' ? 'rejected' : 'pending',
        }
        break
      }
      case 'dispatch':
        requireEvidence(
          decision?.action === 'deliver' && !dispatched && decision.decisionId === event.decisionId,
        )
        dispatched = true
        break
      case 'delivered':
        requireEvidence(decision && dispatched && decision.decisionId === event.decisionId)
        decision = { ...decision, outcome: 'delivered' }
        break
      case 'stop_request':
        requireEvidence(!decision && stopRequestedAt === undefined)
        stopRequestedAt = event.at
        break
      case 'stop_confirmed':
        requireEvidence(
          stopRequestedAt !== undefined && event.durationMs === event.at - stopRequestedAt,
        )
        halt = { reason: 'stopped' }
        stopMs = event.durationMs
        break
      case 'halt':
        halt = event
        if (decision) decision = { ...decision, outcome: 'suspended' }
        break
    }
  }
  const authors = execution.filter(
    (event) => event.kind === 'reserve' && event.role === 'author',
  ).length
  requireEvidence(1 + authors + reviews + fixes <= plan.limits.maxAttempts)
  return {
    grant,
    candidate,
    review,
    reviewDiff,
    decision,
    dispatched,
    halt,
    stopRequestedAt,
    stopMs,
    fixes,
    reviews,
    pending: Boolean(pendingCheck || pendingReview || correction),
    criteria,
  }
}
