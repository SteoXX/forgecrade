import { LocalBranch, Registration } from './intake.js'
import { z } from './shared.js'

export const PreviewId = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]{0,79}(?![\s\S])/)
export const PreviewDigest = z
  .string()
  .length(64)
  .regex(/^[a-f0-9]{64}$/)
const version = z.literal(1)
const text = (max: number) => z.string().min(1).max(max).regex(/\S/u)
const unique = <T>(values: readonly T[]) => new Set(values).size === values.length
const ids = z.array(PreviewId).max(64).refine(unique)
export const PreviewFile = z
  .string()
  .max(240)
  .regex(/^[A-Za-z0-9._-]+(?:\/[A-Za-z0-9._-]+)*(?![\s\S])/)
  .refine((path) =>
    path.split('/').every((part) => !['.', '..', '.git'].includes(part.toLowerCase())),
  )
const files = z.array(PreviewFile).max(64).refine(unique)
export const PreviewKey = z.strictObject({ runId: PreviewId, revision: z.int().positive() })
export type PreviewKey = z.infer<typeof PreviewKey>

export const CaseV1 = z.strictObject({
  version,
  caseId: PreviewId,
  baseSha: LocalBranch.shape.sha.length(40),
  briefDigest: PreviewDigest,
  suiteDigest: PreviewDigest,
  environmentDigest: PreviewDigest,
})
export type CaseV1 = z.infer<typeof CaseV1>
export const PreviewLimits = z.strictObject({
  maxNodes: z.int().min(1).max(3),
  maxAuthors: z.int().min(1).max(2),
  maxAttempts: z.int().min(3).max(9),
  maxCorrections: z.int().min(0).max(2),
  planningMs: z.int().min(1).max(180_000),
  executionMs: z.int().min(1).max(720_000),
})
const criteria = z
  .array(z.strictObject({ id: PreviewId, text: text(1000) }))
  .min(1)
  .max(64)
  .refine((items) => unique(items.map(({ id }) => id)))
export const PreviewBriefV1 = PreviewKey.extend({
  version,
  caseId: PreviewId,
  project: Registration.shape.name.refine((name) => name === name.trim()),
  branch: LocalBranch.shape.branch,
  baseSha: CaseV1.shape.baseSha,
  objective: text(4000),
  constraints: z.array(text(1000)).max(32).refine(unique),
  criteria,
})
export const PreviewManifestV1 = z.strictObject({
  version,
  caseId: PreviewId,
  profile: z.literal('m17-preview-v1'),
  environmentDigest: PreviewDigest,
  suites: z.strictObject({ visibleDigest: PreviewDigest, sealedDigest: PreviewDigest }),
  source: z.strictObject({ briefDigest: PreviewDigest, suiteDigest: PreviewDigest }).optional(),
  files: z
    .array(z.strictObject({ path: PreviewFile, writable: z.boolean() }))
    .min(1)
    .max(64)
    .refine((items) => unique(items.map(({ path }) => path))),
  checks: z
    .array(
      z.strictObject({
        id: PreviewId,
        argv: z
          .array(
            z
              .string()
              .min(1)
              .max(240)
              .refine((value) => !value.includes('\0') && !/[\r\n]/.test(value)),
          )
          .min(1)
          .max(16),
        timeoutMs: z.int().min(1).max(720_000),
      }),
    )
    .min(1)
    .max(64)
    .refine((items) => unique(items.map(({ id }) => id))),
  limits: PreviewLimits,
})
export const PlanV1 = PreviewKey.extend({
  version,
  case: CaseV1,
  policyDigest: PreviewDigest,
  limits: PreviewLimits,
  nodes: z
    .array(
      z.strictObject({
        id: PreviewId,
        needs: ids,
        reads: files,
        writes: files.refine((paths) => paths.length > 0),
        criteria: ids.refine((items) => items.length > 0),
        checkIds: ids.refine((checks) => checks.length > 0),
      }),
    )
    .min(1)
    .max(3)
    .refine((nodes) => unique(nodes.map(({ id }) => id))),
})
export type PlanV1 = z.infer<typeof PlanV1>

export const previewProvenanceV1 = Object.freeze({
  agent: 'file-peer-v1',
  template: 'preview-context-v1',
  runtime: 'local-json-v1',
  document: 'm17-preview-v1',
  prompt: 'n/a',
  modelRequested: 'n/a',
  modelObserved: 'n/a',
  reasoningRequested: 'n/a',
  reasoningObserved: 'n/a',
  skill: 'n/a',
} as const)
const provenance = z.strictObject({
  agent: z.literal(previewProvenanceV1.agent),
  template: z.literal(previewProvenanceV1.template),
  runtime: z.literal(previewProvenanceV1.runtime),
  document: z.literal(previewProvenanceV1.document),
  prompt: z.literal(previewProvenanceV1.prompt),
  modelRequested: z.literal(previewProvenanceV1.modelRequested),
  modelObserved: z.literal(previewProvenanceV1.modelObserved),
  reasoningRequested: z.literal(previewProvenanceV1.reasoningRequested),
  reasoningObserved: z.literal(previewProvenanceV1.reasoningObserved),
  skill: z.literal(previewProvenanceV1.skill),
})

export const PreviewContextV1 = PreviewKey.extend({
  version,
  role: z.literal('planner'),
  profile: PreviewManifestV1.shape.profile,
  provenance,
  case: CaseV1,
  policyDigest: PreviewDigest,
  limits: PreviewLimits,
  objective: PreviewBriefV1.shape.objective,
  constraints: PreviewBriefV1.shape.constraints,
  criteria,
  files: z
    .array(z.strictObject({ path: PreviewFile, writable: z.boolean(), digest: PreviewDigest }))
    .min(1)
    .max(64)
    .refine((items) => unique(items.map(({ path }) => path))),
  checks: z
    .array(z.strictObject({ id: PreviewId, timeoutMs: z.int().min(1).max(720_000) }))
    .min(1)
    .max(64)
    .refine((items) => unique(items.map(({ id }) => id))),
})
export type PreviewContextV1 = z.infer<typeof PreviewContextV1>
const question = text(500).regex(/^[^\r\n]+$/)
export const PreviewPeerV1 = z.discriminatedUnion('kind', [
  z.strictObject({
    version,
    contextDigest: PreviewDigest,
    kind: z.literal('proposal'),
    plan: PlanV1,
  }),
  z.strictObject({ version, contextDigest: PreviewDigest, kind: z.literal('question'), question }),
  z.strictObject({
    version,
    contextDigest: PreviewDigest,
    kind: z.literal('refusal'),
    reason: z.literal('outside_scope'),
  }),
])
export const PreviewRefusal = z.enum([
  'invalid_input',
  'repository_unavailable',
  'base_drift',
  'invalid_reply',
  'context_mismatch',
  'plan_binding',
  'budget',
  'missing_predecessor',
  'cycle',
  'file_scope',
  'check_scope',
  'criterion_coverage',
  'unordered_access',
  'outside_scope',
  'unknown_preview',
  'incompatible_replay',
  'journal_busy',
  'revision_conflict',
  'planning_pending',
  'planning_timeout',
  'peer_unavailable',
  'digest_mismatch',
  'execution_busy',
  'execution_unavailable',
  'preview_unconfirmed',
  'delivery_unavailable',
  'decision_consumed',
])
export type PreviewRefusal = z.infer<typeof PreviewRefusal>
export const PreviewOutcomeV1 = z.discriminatedUnion('kind', [
  z.strictObject({
    kind: z.literal('proposal'),
    plan: PlanV1,
    planDigest: PreviewDigest,
    order: ids,
  }),
  z.strictObject({ kind: z.literal('question'), question }),
  z.strictObject({ kind: z.literal('refusal'), reason: PreviewRefusal }),
])
export type PreviewOutcomeV1 = z.infer<typeof PreviewOutcomeV1>
export const previewPhases = ['intent', 'outcome', 'confirmation'] as const
export const PreviewReceiptV1 = PreviewKey.extend({
  version,
  contextDigest: PreviewDigest,
  sequence: z.int().positive(),
  phase: z.enum(previewPhases),
})
export type PreviewReceiptV1 = z.infer<typeof PreviewReceiptV1>
export const PreviewIntentV1 = z.strictObject({
  version,
  context: PreviewContextV1,
  contextDigest: PreviewDigest,
  manifest: PreviewManifestV1,
  project: PreviewBriefV1.shape.project,
  branch: PreviewBriefV1.shape.branch,
  rootScope: PreviewDigest,
  repositoryIdentity: PreviewDigest,
})
export type PreviewIntentV1 = z.infer<typeof PreviewIntentV1>
export const PreviewConfirmationV1 = z.strictObject({
  version,
  planDigest: PreviewDigest,
  at: z.int().nonnegative(),
})
export const PreviewResponseV1 = z.discriminatedUnion('kind', [
  PreviewOutcomeV1.options[0].extend({ receipt: PreviewReceiptV1 }),
  PreviewOutcomeV1.options[1].extend({
    status: z.literal('needs_input'),
    receipt: PreviewReceiptV1,
  }),
  PreviewOutcomeV1.options[2].extend({ receipt: PreviewReceiptV1.nullable() }),
  z.discriminatedUnion('status', [
    z.strictObject({
      kind: z.literal('result'),
      status: z.literal('preview_confirmed'),
      planDigest: PreviewDigest,
      confirmedAt: PreviewConfirmationV1.shape.at,
      receipt: PreviewReceiptV1.extend({ phase: z.literal('confirmation') }),
    }),
    z.strictObject({
      kind: z.literal('result'),
      status: z.literal('preview_events'),
      receipts: z.array(PreviewReceiptV1).max(100),
    }),
  ]),
])
export type PreviewConfirmationV1 = z.infer<typeof PreviewConfirmationV1>
export type PreviewResponseV1 = z.infer<typeof PreviewResponseV1>
export type PreviewBriefV1 = z.infer<typeof PreviewBriefV1>
export type PreviewManifestV1 = z.infer<typeof PreviewManifestV1>
