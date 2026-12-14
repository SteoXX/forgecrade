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

export const ReviewFindingV1 = z.strictObject({
  criterion: PreviewId,
  path: PreviewFile,
  line: z.int().positive(),
  lineDigest: PreviewDigest,
  message: z
    .string()
    .min(1)
    .max(500)
    .refine((value) => /\S/u.test(value)),
})
const verdictFields = z.strictObject({
  verdict: z.enum(['approve', 'veto']),
  findings: z.array(ReviewFindingV1).max(16),
})
const consistentVerdict = ({ verdict, findings }: z.infer<typeof verdictFields>) =>
  (verdict === 'veto') === findings.length > 0 &&
  new Set(findings.map(({ path, line }) => path + ':' + line)).size === findings.length

export const ReviewReplyV1 = verdictFields
  .extend({ version, contextDigest: PreviewDigest })
  .refine(consistentVerdict)
export const ReviewV1 = PreviewKey.extend({
  ...verdictFields.shape,
  version,
  attemptId: id,
  reviewer: z.literal('offline-review-file-v1'),
  candidateSha: sha,
  contextDigest: PreviewDigest,
  criteria: z
    .array(PreviewId)
    .min(1)
    .max(64)
    .refine((ids) => new Set(ids).size === ids.length),
}).refine(consistentVerdict)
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
  }),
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
  event.extend({ kind: z.literal('halt'), reason: DeliveryReason }),
])
export type DeliveryEvent = z.infer<typeof DeliveryEvent>
