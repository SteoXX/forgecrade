import { z } from './shared.js'
import { PlanTurn } from './plan.js'
import { TextSelection, WorkMode, WorkPlan } from './workflow.js'

const digest = z.string().regex(/^[0-9a-f]{64}$/)
const fields = {
  id: z.uuid(),
  token: z.int().positive(),
  context: digest,
  role: z.literal('suggest'),
  version: z.union([z.literal(1), z.literal(2)]),
  turns: z.literal(1),
}
export const Reservation = z.strictObject(fields)
export type Reservation = z.infer<typeof Reservation>
export const suggestionFiles = z.tuple([z.literal('index.mjs'), z.literal('index.test.mjs')])
export const Suggestion = z.strictObject({
  ops: TextSelection.shape.operations.min(1),
  files: z.literal('index'),
})
export function parseSuggestion(value: string) {
  const output = z
    .union([Suggestion, z.strictObject({ issue: z.literal('unclear') })])
    .parse(JSON.parse(value))
  // Only canonical keys and values, allowing JSON whitespace but not duplicate keys.
  if (JSON.stringify(output) !== value.replace(/[ \t\r\n]/g, ''))
    throw new Error('Unconfirmed suggestion')
  return output
}
const problem = z.enum([
  'unclear',
  'scope',
  'example',
  'source',
  'unconfirmed',
  'mismatch',
  'rate_limit',
  'quota',
  'timeout',
  'auth',
  'provider',
  'cancelled',
])
export const Planning = z.strictObject({
  ...fields,
  mode: WorkMode,
  startedAt: z.int().nonnegative(),
  expiresAt: z.int().positive(),
  issue: problem.optional(),
  digest: digest.optional(),
  turn: PlanTurn.optional(),
})
export type Planning = z.infer<typeof Planning>
export const SuggestionResult = z.strictObject({
  action: z.literal('suggested'),
  project: z.uuid(),
  run: z.uuid(),
  id: fields.id,
  token: fields.token,
  context: digest,
  verifiedAt: z.int().nonnegative().optional(),
  result: z.union([
    z.strictObject({ issue: problem }),
    z.strictObject({
      suggestion: Suggestion,
      selection: TextSelection,
      plan: WorkPlan,
      digest,
      turn: PlanTurn.optional(),
    }),
  ]),
})
export type SuggestionResult = z.infer<typeof SuggestionResult>
export const Confirmation = z.strictObject({ attempt: z.uuid(), digest, selection: TextSelection })
