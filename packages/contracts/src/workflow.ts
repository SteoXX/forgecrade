import { z } from './shared.js'
import { PlanTurn } from './plan.js'

const sha = PlanTurn.shape.inputSha
const task = z.enum(['spaces', 'upper', 'examples', 'qa', 'review'])
export type WorkTask = z.infer<typeof task>
export const workFiles = ['index.mjs', 'index.test.mjs'] as const
export const workSeed = [
  'export function format(value) { return value }\n',
  '// Add regression tests here.\n',
] as const
export const briefs = [
  {
    request: 'Normalizza gli spazi.',
    criterion: 'Rimuovi gli spazi esterni e riduci ogni sequenza di spazi bianchi a uno spazio.',
    ops: ['spaces'],
  },
  {
    request: 'Converti in maiuscolo.',
    criterion: 'Converti le lettere in maiuscolo senza cambiare gli spazi.',
    ops: ['upper'],
  },
  {
    request: 'Normalizza gli spazi e converti in maiuscolo.',
    criterion:
      'Normalizza gli spazi bianchi, elimina quelli esterni e restituisci il testo in maiuscolo.',
    ops: ['spaces', 'upper'],
  },
] as const
export const WorkPlan = z.strictObject({
  parallel: z.int().min(1).max(2),
  seconds: z.int().min(1).max(15),
  nodes: z
    .array(
      z.strictObject({
        id: task,
        needs: z.array(task).max(2),
        writes: z.array(z.enum(workFiles)).max(1),
      }),
    )
    .min(4)
    .max(5),
})
export type WorkPlan = z.infer<typeof WorkPlan>
export const WorkMode = z.enum(['local', 't3'])
const attempt = z.strictObject({
  id: z.uuid(),
  task,
  number: z.int().min(1).max(3),
  input: sha,
  parents: z.array(sha).min(1).max(2),
})
export type WorkAttempt = z.infer<typeof attempt>
const outcome = z.strictObject({
  id: z.uuid(),
  commit: sha,
  verdict: z.enum(['written', 'passed', 'logic', 'approved', 'rejected']),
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
  'conflict',
  'stopped',
  'exhausted',
  'expired',
  'rejected',
  'qa',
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
    .max(9),
  // Computed on read from the exact candidate, never accepted in a decision.
  diff: z.string().max(65536).optional(),
  gate: WorkGate.optional(),
  reason: reason.optional(),
})
export type Workflow = z.infer<typeof Workflow>
export const workRef = (run: string) => 'refs/forgecrade/private/work/' + run
