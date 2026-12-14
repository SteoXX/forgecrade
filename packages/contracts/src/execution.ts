import { CaseV1, PreviewDigest, PreviewFile, PreviewId, PreviewKey } from './preview.js'
import { z } from './shared.js'

const sha = CaseV1.shape.baseSha
const millis = z.int().nonnegative()
const version = z.literal(1)
const owner = z.uuid()
const checkIds = z.array(PreviewId).max(64)

const check = z.strictObject({
  version,
  caseId: PreviewId,
  candidateSha: sha,
  suiteDigest: PreviewDigest,
  checkId: PreviewId,
  exitCode: z.int().nullable(),
  passed: z.int().nonnegative().nullable(),
  total: z.int().nonnegative().nullable(),
  durationMs: millis.nullable(),
  reason: PreviewId,
})
const counted = { passed: z.int().nonnegative(), total: z.int().positive(), durationMs: millis }
export const CheckV1 = z
  .discriminatedUnion('status', [
    check
      .extend({
        ...counted,
        status: z.literal('pass'),
        exitCode: z.literal(0),
        reason: z.null(),
      })
      .refine(({ passed, total }) => passed === total),
    check
      .extend({
        ...counted,
        status: z.literal('fail'),
        exitCode: z.literal(1),
      })
      .refine(({ passed, total }) => passed < total),
    check.extend({ status: z.literal('timeout'), exitCode: z.null() }),
    check.extend({ status: z.literal('error') }),
    check.extend({
      status: z.literal('skipped'),
      exitCode: z.null(),
      passed: z.null(),
      total: z.null(),
      durationMs: z.null(),
    }),
  ])
  .refine(({ passed, total }) => passed === null || (total !== null && passed <= total))
export type CheckV1 = z.infer<typeof CheckV1>

export const AttemptV1 = PreviewKey.extend({
  version,
  nodeId: PreviewId,
  attemptId: owner,
  runtime: z.literal('offline-file-v1'),
  status: z.literal('dispatched'),
  inputSha: sha,
  parentShas: z.array(sha).max(3),
  contextDigest: PreviewDigest,
})
export type AttemptV1 = z.infer<typeof AttemptV1>

export const ExecutionTapeV1 = z.strictObject({
  version,
  nodes: z
    .array(
      z.strictObject({
        nodeId: PreviewId,
        reads: z.array(z.strictObject({ path: PreviewFile, digest: PreviewDigest })).max(64),
        edits: z
          .array(
            z.strictObject({
              path: PreviewFile,
              before: PreviewDigest,
              text: z
                .string()
                .max(16384)
                .refine((value) => !value.includes('\0')),
            }),
          )
          .min(1)
          .max(64),
      }),
    )
    .min(1)
    .max(3),
})
export type ExecutionTapeV1 = z.infer<typeof ExecutionTapeV1>

export const ExecutionReason = z.enum([
  'completed',
  'stopped',
  'deadline',
  'base_drift',
  'revision_conflict',
  'workspace',
  'collision',
  'peer_mismatch',
  'check_failed',
  'unknown_result',
  'budget',
])
export type ExecutionReason = z.infer<typeof ExecutionReason>

const event = z.strictObject({ at: millis })
export const ExecutionEvent = z.discriminatedUnion('kind', [
  event.extend({
    kind: z.literal('authorize'),
    owner,
    operatorDigest: PreviewDigest,
    planDigest: PreviewDigest,
    peerDigest: PreviewDigest,
    expiresAt: millis,
    aggregateChecks: checkIds.min(1).refine((ids) => new Set(ids).size === ids.length),
  }),
  event.extend({
    kind: z.literal('reserve'),
    attemptId: owner,
    role: z.enum(['setup', 'author', 'aggregate']),
    nodeId: PreviewId,
    parentShas: z.array(sha).max(3),
  }),
  event.extend({ kind: z.literal('dispatch'), attempt: AttemptV1 }),
  event.extend({
    kind: z.literal('peer_receipt'),
    attemptId: owner,
    inputSha: sha,
    parentShas: AttemptV1.shape.parentShas,
    contextDigest: PreviewDigest,
    replyDigest: PreviewDigest,
  }),
  event.extend({
    kind: z.literal('commit'),
    attemptId: owner,
    sha,
    paths: z.array(PreviewFile).max(64),
  }),
  event.extend({
    kind: z.literal('check_intent'),
    attemptId: owner,
    checkId: PreviewId,
    sha,
  }),
  event.extend({
    kind: z.literal('check_receipt'),
    attemptId: owner,
    check: CheckV1,
  }),
  event.extend({
    kind: z.literal('settle'),
    attemptId: owner,
    passed: z.boolean(),
  }),
  event.extend({
    kind: z.literal('attempt_failure'),
    attemptId: owner,
    reason: ExecutionReason.exclude(['completed']),
  }),
  event.extend({ kind: z.literal('stop') }),
  event.extend({ kind: z.literal('finish'), reason: ExecutionReason, candidate: sha.nullable() }),
])
export type ExecutionEvent = z.infer<typeof ExecutionEvent>

const [firstEvent, ...remainingEvents] = ExecutionEvent.options
const sequence = z.int().positive()
const SequencedExecutionEvent = z.discriminatedUnion('kind', [
  firstEvent.extend({ sequence }),
  ...remainingEvents.map((event) => event.extend({ sequence })),
])
export const ExecutionResultV1 = PreviewKey.extend({
  version,
  kind: z.literal('result'),
  planDigest: PreviewDigest,
  status: z.enum(['running', 'stopping', 'qa_passed', 'stopped', 'paused', 'failed']),
  reason: ExecutionReason.nullable(),
  candidateSha: sha.nullable(),
  events: z.array(SequencedExecutionEvent).min(1).max(512),
}).refine(
  ({ status, reason, candidateSha, events }) =>
    (status === 'qa_passed'
      ? reason === 'completed' && candidateSha !== null
      : candidateSha === null) && events.every(({ sequence }, index) => sequence === index + 1),
)
export type ExecutionResultV1 = z.infer<typeof ExecutionResultV1>
