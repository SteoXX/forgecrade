import { z } from './shared.js'
import { PlanTurn } from './plan.js'

export const formatBrief = {
  request: 'Implementa formatMinutes(minutes) in format.mjs e aggiungi test in format.test.mjs.',
  criterion:
    'Per minuti interi da 0 a 5999 restituisci HH:MM con due cifre per campo. Verifica 0, 65 e 5999.',
  command: 'node --test format.test.mjs',
} as const
export const formatRef = 'refs/forgecrade/private/minutes'
const sha = PlanTurn.shape.inputSha
export const MinutesReason = z.enum(['LOGIC', 'TESTS', 'SCOPE', 'UNREADABLE', 'OTHER'])
export function parseMinutesVerdict(output: string, candidate: string) {
  const expected = sha.parse(candidate)
  if (output === 'APPROVE ' + expected) return { pass: true } as const
  // Historical vetoes without a code remain vetoes.
  if (output === 'REJECT ' + expected) return { pass: false } as const
  const [, , reason] = z
    .tuple([z.literal('REJECT'), z.literal(expected), MinutesReason])
    .parse(output.split(' '))
  return { pass: false, reason } as const
}
export const FormatProject = z.strictObject({ run: z.uuid(), base: sha })
export const FormatStart = FormatProject.extend({
  action: z.literal('start'),
  request: z.literal(formatBrief.request),
  criterion: z.literal(formatBrief.criterion),
  command: z.literal(formatBrief.command),
})
export const FormatGate = FormatProject.extend({
  candidate: sha,
  expiresAt: z.int().positive(),
  destination: z.literal(formatRef),
})
export const FormatCommand = z.discriminatedUnion('action', [
  z.strictObject({ action: z.literal('register') }),
  FormatStart,
  FormatProject.extend({ action: z.literal('reconcile') }),
  FormatProject.extend({ action: z.literal('observe'), candidate: sha }),
  FormatGate.extend({ action: z.enum(['approve', 'reject']) }),
])
export type FormatCommand = z.infer<typeof FormatCommand>
export const FormatEvidence = z.strictObject({
  candidate: sha,
  diff: z.string().max(16384),
  exit: z.int(),
  output: z.string().max(256),
  implementation: PlanTurn,
})
export const FormatView = z.strictObject({
  status: z.enum([
    'empty',
    'registered',
    'running',
    'paused',
    'uncertain',
    'failed',
    'review',
    'expired',
    'invalidated',
    'rejected',
    'delivered',
  ]),
  project: FormatProject.optional(),
  evidence: FormatEvidence.optional(),
  reviewer: PlanTurn.optional(),
  reason: MinutesReason.optional(),
  draftChanged: z.literal(true).optional(),
  gate: FormatGate.optional(),
})
export type FormatView = z.infer<typeof FormatView>
