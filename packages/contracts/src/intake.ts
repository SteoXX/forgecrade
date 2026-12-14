import {
  Planning,
  Reservation,
  suggestionFiles,
  SuggestionResult,
  Confirmation,
} from './suggestion.js'
import {
  TextSelection,
  WorkResolution,
  WorkPlan,
  WorkGate,
  WorkMode,
  WorkStep,
  Workflow,
} from './workflow.js'
import { z } from './shared.js'

export const LocalId = z.uuid()
const sha = z.string().regex(/^[0-9a-f]{40}$/)
const name = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/)
const branch = z
  .string()
  .min(1)
  .max(240)
  .regex(/^[^\s~^:?*[\\]+$/u)
const time = z.int().nonnegative()
export const Profile = z.enum(['intake', 'test', 'build'])
export type Profile = z.infer<typeof Profile>
export const profileCommands = {
  intake: 'Solo richiesta',
  test: 'node --test index.test.mjs',
  build: 'node build.mjs',
} as const
const priority = z.enum(['low', 'normal', 'high'])
export const standaloneChecks = 2
const budget = z.union([z.literal(5), z.literal(10), z.literal(15)])
const note = z.string().max(2000)
const text = z.string().max(4000).regex(/\S/u)
const revision = z.int().positive()
const scoped = { key: LocalId, project: LocalId, version: revision }
const request = {
  branch,
  sha,
  profile: Profile,
  request: text,
  criteria: note,
  question: note,
  priority,
  seconds: budget,
}
export const Registration = z.strictObject({
  key: LocalId,
  name,
  root: z.string().regex(/^[a-f0-9]{64}$/),
})
export type Registration = z.infer<typeof Registration>
const compose = z.strictObject({
  ...scoped,
  action: z.literal('compose'),
  run: LocalId,
  sha,
  selection: TextSelection,
})
const suggest = z.strictObject({
  ...scoped,
  action: z.literal('suggest'),
  run: LocalId,
  sha,
  files: suggestionFiles,
  mode: WorkMode,
})
export const IntakeCommand = z.discriminatedUnion('action', [
  suggest,
  z.strictObject({ ...scoped, action: z.literal('cancelPlanner'), run: LocalId, attempt: LocalId }),
  compose,
  z.strictObject({ ...scoped, action: z.literal('configure'), profile: Profile }),
  z.strictObject({ ...scoped, action: z.literal('reset') }),
  z.strictObject({
    ...scoped,
    action: z.literal('launch'),
    run: LocalId,
    sha,
    mode: WorkMode,
    plan: WorkPlan,
    confirmation: Confirmation.optional(),
  }),
  z.strictObject({ ...scoped, action: z.literal('pause'), run: LocalId }),
  z.strictObject({
    ...scoped,
    action: z.literal('decide'),
    run: LocalId,
    gate: WorkGate,
    choice: z.enum(['approve', 'reject']),
  }),
  z.strictObject({ ...scoped, action: z.literal('start'), ...request }),
  z.strictObject({ ...scoped, action: z.literal('clarify'), run: LocalId, answer: text }),
  z.strictObject({
    ...scoped,
    action: z.literal('authorize'),
    run: LocalId,
    sha,
    profile: z.enum(['test', 'build']),
  }),
])
export type IntakeCommand = z.infer<typeof IntakeCommand>
export const RegistryEntry = z.strictObject({ id: LocalId, name })
export const Registry = z.array(RegistryEntry)
export type Registry = z.infer<typeof Registry>
export const LocalBranch = z.strictObject({ branch, sha, node: z.boolean() })
export const CheckResult = z.strictObject({
  exit: z.int().min(-1).max(255),
  durationMs: time,
  outcome: z.enum(['passed', 'failed', 'interrupted', 'unavailable']),
})
export type CheckResult = z.infer<typeof CheckResult>
export const ProjectResult = z.strictObject({
  action: z.literal('result'),
  project: LocalId,
  run: LocalId,
  authorization: LocalId,
  result: CheckResult,
})
export const ProjectEvent = z.strictObject({
  version: revision,
  at: time,
  data: z.union([
    IntakeCommand,
    compose.extend({ resolution: WorkResolution }),
    suggest.extend({ reservation: Reservation }),
    SuggestionResult,
    ProjectResult,
    WorkStep,
  ]),
})
export type ProjectEvent = z.infer<typeof ProjectEvent>
export const IntakeRun = z.strictObject({
  ...request,
  id: LocalId,
  configuration: revision,
  at: time,
  answers: z.array(z.strictObject({ id: LocalId, question: note, answer: text, at: time })),
  pending: note,
  status: z.enum([
    'needs_input',
    'ready',
    'checking',
    'planning',
    'passed',
    'failed',
    'interrupted',
    'unavailable',
    'superseded',
    'workflow',
  ]),
  planning: Planning.optional(),
  plannerPersisting: z.literal(true).optional(),
  previewBlocked: z.literal(true).optional(),
  selection: TextSelection.optional(),
  proposal: WorkPlan.optional(),
  workflow: Workflow.optional(),
  authorization: LocalId.optional(),
  result: CheckResult.optional(),
})
export type IntakeRun = z.infer<typeof IntakeRun>
export const ProjectView = RegistryEntry.extend({
  version: revision,
  profile: Profile,
  liveWork: z.literal(true).optional(),
  branches: z.array(LocalBranch),
  runs: z.array(IntakeRun),
  audit: z.array(
    z.strictObject({
      at: time,
      version: revision,
      kind: z.enum([
        'register',
        'configure',
        'reset',
        'start',
        'clarify',
        'authorize',
        'result',
        'compose',
        'suggest',
        'cancelPlanner',
        'suggested',
        'launch',
        'pause',
        'decide',
        'step',
      ]),
      run: LocalId.optional(),
    }),
  ),
})
export type ProjectView = z.infer<typeof ProjectView>
export const StoredProject = RegistryEntry.extend({
  at: time,
  identity: z.string().regex(/^[a-f0-9]{64}$/),
})
export const ProjectList = z.strictObject({ root: Registration.shape.root, projects: Registry })
export type ProjectList = z.infer<typeof ProjectList>

export const SnapshotRequest = z.strictObject({ digest: Registration.shape.root })
export const RestoreReport = SnapshotRequest.extend({
  version: z.literal(1),
  projects: z.int().nonnegative(),
  repositories: z.int().nonnegative(),
  receipts: z.int().nonnegative(),
  unresolved: z.int().nonnegative(),
  folder: z.string().regex(/^restore-[A-Za-z0-9]{6}$/),
})
export type RestoreReport = z.infer<typeof RestoreReport>
