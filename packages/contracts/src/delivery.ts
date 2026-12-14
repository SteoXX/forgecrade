import { AttemptV1, CheckV1, ExecutionTapeV1 } from './execution.js'
import {
  CaseV1,
  PreviewBriefV1,
  PreviewDigest,
  PreviewFile,
  PreviewId,
  PreviewKey,
} from './preview.js'
import { z } from './shared.js'

const sha = CaseV1.shape.baseSha
const time = z.int().nonnegative()
const id = z.uuid()
const version = z.literal(1)

const probeId = z.literal('review-id-filter')
const inputId = z.string().regex(/^review-probe-[A-Za-z0-9]{1,16}$/)
const note = z
  .string()
  .min(1)
  .max(500)
  .refine((value) => /\S/u.test(value))
export const ReviewProbeV1 = z.strictObject({
  criterion: z.literal('status'),
  path: z.literal('src/select.mjs'),
  line: z.int().positive(),
  lineDigest: PreviewDigest,
  severity: z.literal('blocking'),
  inputId,
  message: note,
  suggestion: note,
})
export type ReviewProbeV1 = z.infer<typeof ReviewProbeV1>
const probeBinding = z.strictObject({
  attemptId: id,
  candidateSha: sha,
  proposalDigest: PreviewDigest,
  suiteDigest: PreviewDigest,
  inputId,
})
const probeCheck = probeBinding.extend({ version, id: probeId, durationMs: time })
const completedProbe = probeCheck.extend({ exitCode: z.literal(0), outputDigest: PreviewDigest })
const failedProbe = completedProbe.extend({ status: z.literal('fail') })
export const ReviewProbeReceiptV1 = z.discriminatedUnion('status', [
  completedProbe.extend({ status: z.literal('pass') }),
  failedProbe,
  probeCheck.extend({
    status: z.literal('timeout'),
    exitCode: z.null(),
    reason: z.literal('deadline'),
  }),
  probeCheck.extend({
    status: z.literal('error'),
    exitCode: z.int().nullable(),
    reason: z.enum(['runner_error', 'sandbox_error', 'invalid_result']),
  }),
])
export type ReviewProbeReceiptV1 = z.infer<typeof ReviewProbeReceiptV1>

export const ReviewFindingV1 = ReviewProbeV1.extend({ failedCheck: failedProbe })
const reviewProposals = z
  .array(ReviewProbeV1)
  .max(4)
  .refine(
    (items) => new Set(items.map(({ path, line }) => path + ':' + line)).size === items.length,
  )
export const ReviewContextV1 = z.strictObject({
  version,
  role: z.literal('reviewer'),
  candidateSha: sha,
  criteria: PreviewBriefV1.shape.criteria,
  diff: z.string().min(1).max(196608),
  checks: z.array(CheckV1).max(65),
})
export type ReviewContextV1 = z.infer<typeof ReviewContextV1>
export const ReviewRequestV1 = z.strictObject({
  version,
  attemptId: id,
  contextDigest: PreviewDigest,
  context: ReviewContextV1,
})
export type ReviewRequestV1 = z.infer<typeof ReviewRequestV1>

export const ReviewReplyV1 = z.strictObject({
  proposals: reviewProposals,
  version,
  attemptId: id,
  candidateSha: sha,
  contextDigest: PreviewDigest,
  criteria: z
    .array(PreviewId)
    .min(1)
    .max(64)
    .refine((ids) => new Set(ids).size === ids.length),
})
export const ReviewV1 = PreviewKey.extend({
  ...ReviewReplyV1.shape,
  verdict: z.enum(['approve', 'veto']),
  findings: z.array(ReviewFindingV1).max(4),
  reviewer: z.literal('offline-coda-review-v1'),
  reviewerDigest: PreviewDigest,
  replyDigest: PreviewDigest,
  durationMs: time,
}).refine(({ verdict, findings }) => (verdict === 'veto') === findings.length > 0)
export type ReviewV1 = z.infer<typeof ReviewV1>

export const CorrectionTapeV1 = z.strictObject({
  version,
  reviewAttemptId: id,
  edits: ExecutionTapeV1.shape.nodes.element.shape.edits,
})

export type CorrectionTapeV1 = z.infer<typeof CorrectionTapeV1>

export const DecisionIntentV1 = PreviewKey.extend({
  version,
  decisionId: id,
  operatorDigest: PreviewDigest,
  project: PreviewBriefV1.shape.project,
  attemptId: id,
  reviewAttemptId: id,
  candidateSha: sha,
  baseSha: sha,
  planDigest: PreviewDigest,
  diffDigest: PreviewDigest,
  evidenceDigest: PreviewDigest,
  action: z.enum(['deliver', 'reject']),
  risk: z.literal('local'),
  destination: z.string().regex(/^refs\/forgecrade\/delivery\/[a-f0-9]{64}$/),
  expiresAt: time,
})
export type DecisionIntentV1 = z.infer<typeof DecisionIntentV1>
export const DecisionV1 = DecisionIntentV1.extend({
  outcome: z.enum(['pending', 'delivered', 'rejected', 'suspended']),
  consumedAt: time,
}).refine(
  ({ action, outcome, consumedAt, expiresAt }) =>
    consumedAt < expiresAt &&
    (action === 'reject'
      ? outcome === 'rejected' || outcome === 'suspended'
      : outcome !== 'rejected'),
)
export type DecisionV1 = z.infer<typeof DecisionV1>

export const DeliveryReason = z.enum([
  'unknown_result',
  'base_drift',
  'revision_conflict',
  'workspace',
  'deadline',
  'budget',
  'check_failed',
  'peer_mismatch',
  'review_conflict',
  'stopped',
  'not_dispatched',
])
export type DeliveryReason = z.infer<typeof DeliveryReason>
const event = z.strictObject({ at: time })
export const DeliveryEvent = z.discriminatedUnion('kind', [
  event.extend({ kind: z.literal('check_intent'), attemptId: id, checkId: PreviewId, sha }),
  event.extend({ kind: z.literal('check_receipt'), attemptId: id, check: CheckV1 }),
  event.extend({
    kind: z.literal('review_intent'),
    attemptId: id,
    contextDigest: PreviewDigest,
    diffDigest: PreviewDigest,
    candidateSha: sha,
    reviewerDigest: PreviewDigest,
  }),
  event.extend({ kind: z.literal('review_check_intent'), ...probeBinding.shape }),
  event.extend({ kind: z.literal('review_check_receipt'), check: ReviewProbeReceiptV1 }),
  event.extend({ kind: z.literal('review'), review: ReviewV1 }),
  event.extend({
    kind: z.literal('correction_intent'),
    attempt: AttemptV1,
    reviewAttemptId: id,
    replyDigest: PreviewDigest,
  }),
  event.extend({
    kind: z.literal('corrected'),
    attemptId: id,
    sha,
    paths: z.array(PreviewFile).min(1).max(16),
  }),
  event.extend({ kind: z.literal('decision'), intent: DecisionIntentV1 }),
  event.extend({ kind: z.literal('dispatch'), decisionId: id }),
  event.extend({ kind: z.literal('delivered'), decisionId: id }),
  event.extend({ kind: z.literal('stop_request') }),
  event.extend({ kind: z.literal('stop_confirmed'), durationMs: time }),
  event.extend({ kind: z.literal('halt'), reason: DeliveryReason.exclude(['stopped']) }),
])
export type DeliveryEvent = z.infer<typeof DeliveryEvent>

const [first, ...others] = DeliveryEvent.options
const sequence = z.int().positive()
const DeliveryLog = z
  .array(
    z.discriminatedUnion('kind', [
      first.extend({ sequence }),
      ...others.map((entry) => entry.extend({ sequence })),
    ]),
  )
  .max(64)
  .refine((events) => events.every((entry, index) => entry.sequence === index + 1))

export const DeliveryResultV1 = PreviewKey.extend({
  version,
  kind: z.literal('result'),
  planDigest: PreviewDigest,
  status: z.enum([
    'paused',
    'failed',
    'stopping',
    'stopped',
    'pending',
    'delivered',
    'rejected',
    'suspended',
    'vetoed',
    'awaiting_decision',
    'awaiting_qa',
    'awaiting_review',
  ]),
  reason: DeliveryReason.nullable(),
  stopMs: time.nullable(),
  candidateSha: sha,
  review: ReviewV1.nullable(),
  evidenceDigest: PreviewDigest.nullable(),
  decision: DecisionV1.nullable(),
  corrections: z.int().min(0).max(2),
  reviews: z.int().min(0).max(3),
  events: DeliveryLog,
})
export const DeliveryStopV1 = PreviewKey.extend({
  version,
  kind: z.literal('delivery_stop'),
  status: z.enum(['stopping', 'stopped', 'paused']),
  reason: DeliveryReason.nullable(),
  stopMs: time.nullable(),
  events: DeliveryLog,
})
export const DeliveryResponseV1 = z.discriminatedUnion('kind', [
  DeliveryResultV1,
  DeliveryStopV1,
  z.strictObject({
    version,
    kind: z.literal('review_context'),
    context: ReviewContextV1,
    contextDigest: PreviewDigest,
  }),
])
