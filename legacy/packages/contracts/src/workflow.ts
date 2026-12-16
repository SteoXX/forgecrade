import { z } from './shared.js'
import { PlanTurn } from './plan.js'

export const workLimits = Object.freeze({
  workers: 2,
  repairs: 2,
  attempts: 9,
  plannerMs: 180000,
  planMs: 720000,
})
const sha = PlanTurn.shape.inputSha
const task = z.enum(['spaces', 'trim', 'upper', 'lower', 'examples', 'qa', 'review'])
export type WorkTask = z.infer<typeof task>
export const workFiles = ['index.mjs', 'index.test.mjs'] as const
export const workSeed = [
  'export function format(value) { return value }\n',
  '// Add regression tests here.\n',
] as const
export const labelFiles = ['label.mjs', 'label.test.mjs'] as const
const allowedFile = z.enum([...workFiles, ...labelFiles])
const exampleText = z
  .string()
  .max(80)
  .regex(/^[A-Za-z0-9 À-ÖØ-öø-ÿ-]*$/u)
export const TextSelection = z.strictObject({
  operations: z.array(z.enum(['trim', 'spaces', 'upper', 'lower'])).max(2),
  files: z.array(allowedFile).max(2),
  input: exampleText,
  expected: exampleText,
})
export type TextSelection = z.infer<typeof TextSelection>
export const workRevision = { planner: z.literal(2), validator: z.literal(2) }
const binding = z.strictObject({
  ...workRevision,
  project: z.uuid(),
  run: z.uuid(),
  sha,
  selection: TextSelection,
  source: z.enum(['standard', 'local']),
})
export const WorkPlan = z.strictObject({
  binding: binding.optional(),
  parallel: z.int().min(1).max(workLimits.workers),
  seconds: z.int().min(1).max(15),
  nodes: z
    .array(
      z.strictObject({
        id: task,
        needs: z.array(task).max(2),
        writes: z.array(allowedFile).max(1),
      }),
    )
    .min(4)
    .max(5),
})
export type WorkPlan = z.infer<typeof WorkPlan>
export const WorkResolution = z.union([
  z.strictObject({ ...workRevision, issue: z.enum(['operation', 'files', 'example', 'source']) }),
  z.strictObject({ ...workRevision, proposal: WorkPlan }),
])
export type WorkResolution = z.infer<typeof WorkResolution>
export const WorkMode = z.enum(['local', 't3'])
const attempt = z.strictObject({
  id: z.uuid(),
  task,
  number: z
    .int()
    .min(1)
    .max(1 + workLimits.repairs),
  input: sha,
  parents: z.array(sha).min(1).max(2),
})
export type WorkAttempt = z.infer<typeof attempt>
const outcome = z.strictObject({
  id: z.uuid(),
  commit: sha,
  // Absent on pre-M11b journals. A test-only repair requires all three observations.
  checks: z
    .union([
      z.strictObject({ independent: z.literal(1), generated: z.null() }),
      z.strictObject({ independent: z.literal(0), generated: z.literal(0) }),
      z.strictObject({
        independent: z.literal(0),
        generated: z.literal(1),
        disputed: z.literal(0),
      }),
    ])
    .optional(),
  verdict: z.enum(['written', 'passed', 'logic', 'test_fault', 'approved', 'rejected']),
  turn: PlanTurn.optional(),
  exit: z.int().min(0).max(255).optional(),
  durationMs: z.int().nonnegative().optional(),
  reason: z.enum(['LOGIC', 'TESTS', 'SCOPE', 'UNREADABLE', 'OTHER']).optional(),
})
export type WorkOutcome = z.infer<typeof outcome>
export const WorkGate = z.strictObject({
  id: z.uuid(),
  candidate: sha,
  expiresAt: z.int().positive(),
})
const reason = z.enum([
  'ambiguous',
  'rate_limit',
  'quota',
  'timeout',
  'auth',
  'provider',
  'conflict',
  'stopped',
  'exhausted',
  'expired',
  'rejected',
  'qa',
  'qa_acceptance',
  'qa_generated',
])
export const WorkStep = z.strictObject({
  action: z.literal('step'),
  project: z.uuid(),
  run: z.uuid(),
  step: z.discriminatedUnion('kind', [
    z.strictObject({ kind: z.literal('reserve'), attempt }),
    z.strictObject({ kind: z.literal('finish'), outcome }),
    z.strictObject({ kind: z.literal('hold'), reason }),
    z.strictObject({ kind: z.literal('gate'), gate: WorkGate }),
    z.strictObject({ kind: z.literal('delivered'), candidate: sha }),
  ]),
})
export type WorkStep = z.infer<typeof WorkStep>
export const Workflow = z.strictObject({
  mode: WorkMode,
  plan: WorkPlan,
  launchVersion: z.int().positive(),
  startedAt: z.int().nonnegative(),
  status: z.enum(['running', 'paused', 'gate', 'approved', 'rejected', 'delivered']),
  attempts: z
    .array(
      attempt.extend({
        startedAt: z.int(),
        finishedAt: z.int().optional(),
        outcome: outcome.optional(),
      }),
    )
    .max(workLimits.attempts),
  // Computed on read from the exact candidate, never accepted in a decision.
  pendingDelivery: z.literal(true).optional(),
  diff: z.string().max(65536).optional(),
  gate: WorkGate.optional(),
  reason: reason.optional(),
})
export type Workflow = z.infer<typeof Workflow>
export const workRef = (run: string) => 'refs/forgecrade/private/work/' + run
