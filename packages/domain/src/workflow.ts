import {
  approvalLifetimeMs,
  workLimits,
  labelFiles,
  workFiles,
  WorkPlan,
  type IntakeRun,
  type TextSelection,
  type WorkResolution,
  type WorkTask,
  type WorkStep,
} from '@forgecrade/contracts'
import { Conflict } from './conflict.js'

function check(ok: unknown): asserts ok {
  if (!ok) throw new Conflict('Invalid workflow')
}
export const sameWork = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b)

// Frozen validator for launches recorded before explicit composition. No new proposal uses it.
const legacyBriefs = [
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
function historicalOps(run: IntakeRun) {
  const criterion = run.criteria.trim() || run.answers[0]?.answer.trim()
  const legacy = legacyBriefs.find(
    (b) => b.request === run.request.trim() && b.criterion === criterion,
  )
  check(legacy && !run.question.trim() && !run.selection)
  return legacy.ops
}

type Ops = TextSelection['operations']
export function formatExample(ops: Ops, value: string) {
  return ops.reduce((text, op) => {
    switch (op) {
      case 'trim':
        return text.trim()
      case 'spaces':
        return text.trim().split(/\s+/).join(' ')
      case 'upper':
        return text.toUpperCase()
      case 'lower':
        return text.toLowerCase()
      default:
        throw new Conflict('Unsupported operation')
    }
  }, value)
}
export function selectedFiles(files: TextSelection['files']) {
  if (sameWork(files, workFiles)) return workFiles
  if (sameWork(files, labelFiles)) return labelFiles
  return undefined
}
export function selectionIssue(selection: TextSelection) {
  const { operations: ops, files, input, expected } = selection
  if (
    !ops.length ||
    (ops.length === 2 &&
      !((ops[0] === 'trim' || ops[0] === 'spaces') && (ops[1] === 'upper' || ops[1] === 'lower')))
  )
    return 'operation'
  if (!selectedFiles(files)) return 'files'
  // Each selected step must be observable, not just a no-op on the supplied example.
  if (
    !input.length ||
    formatExample(ops, input) !== expected ||
    ops.some(
      (op) =>
        formatExample(
          ops.filter((other) => other !== op),
          input,
        ) === expected,
    )
  )
    return 'example'
  return undefined
}
export const clarifications = {
  operation: 'Scegli una trasformazione degli spazi, delle lettere o entrambe.',
  files: 'Indica la coppia di file da modificare nella base registrata.',
  example: 'Inserisci un esempio coerente che mostri ogni operazione selezionata.',
  source:
    'La coppia non è confermata sulla base. Verifica file, contenuto, branch e assenza di remoti.',
} as const
type Files = typeof workFiles | typeof labelFiles
function scope(id: WorkTask, files: Files) {
  switch (id) {
    case 'spaces':
    case 'trim':
    case 'upper':
    case 'lower':
      return [files[0]]
    case 'examples':
      return [files[1]]
    default:
      return []
  }
}
// Pure read-only planner. No provider, Git mutation, execution policy or reservation.
export function proposeWork(
  project: string,
  run: IntakeRun,
  selection: TextSelection,
  source: 'standard' | 'local' | undefined,
): WorkResolution {
  const revision = { planner: 2, validator: 2 } as const
  const issue = selectionIssue(selection)
  if (issue) return { ...revision, issue }
  if (!source) return { ...revision, issue: 'source' }
  const files = selectedFiles(selection.files)
  check(files)
  const nodes: WorkPlan['nodes'] = []
  let previous: WorkTask | undefined
  for (const op of selection.operations) {
    nodes.push({ id: op, needs: previous ? [previous] : [], writes: [files[0]] })
    previous = op
  }
  check(previous)
  nodes.push(
    { id: 'examples', needs: [], writes: [files[1]] },
    { id: 'qa', needs: [previous, 'examples'], writes: [] },
    { id: 'review', needs: ['qa'], writes: [] },
  )
  const proposal = WorkPlan.parse({
    binding: { ...revision, project, run: run.id, sha: run.sha, selection, source },
    parallel: run.priority === 'low' ? 1 : workLimits.workers,
    seconds: run.seconds,
    nodes,
  })
  return { ...revision, proposal }
}

// Replay validates the stored graph and its immutable inputs without calling the planner.
export function validateWork(run: IntakeRun, input: unknown, project: string) {
  const plan = WorkPlan.parse(input)
  const { binding } = plan
  check(
    run.profile === 'test' &&
      !run.pending &&
      plan.seconds === run.seconds &&
      plan.parallel === (run.priority === 'low' ? 1 : workLimits.workers),
  )
  if (binding) {
    check(
      binding.project === project &&
        binding.run === run.id &&
        binding.sha === run.sha &&
        sameWork(binding.selection, run.selection),
    )
    check(!selectionIssue(binding.selection))
    check(binding.source !== 'standard' || sameWork(binding.selection.files, workFiles))
  }
  const ops: readonly WorkTask[] = binding ? binding.selection.operations : historicalOps(run)
  const files = binding ? selectedFiles(binding.selection.files) : workFiles
  check(files)
  const nodes = new Map(plan.nodes.map((n) => [n.id, n]))
  check(nodes.size === plan.nodes.length)
  const reachable = new Map<WorkTask, Set<WorkTask>>()
  function visit(id: WorkTask, stack: WorkTask[]): Set<WorkTask> {
    check(!stack.includes(id))
    const node = nodes.get(id)
    check(node && new Set(node.needs).size === node.needs.length)
    const ancestors = new Set(node.needs)
    for (const dep of node.needs)
      for (const parent of visit(dep, [...stack, id])) ancestors.add(parent)
    reachable.set(id, ancestors)
    return ancestors
  }
  for (const id of nodes.keys()) visit(id, [])
  for (const a of plan.nodes)
    for (const b of plan.nodes) {
      if (a === b || reachable.get(a.id)?.has(b.id) || reachable.get(b.id)?.has(a.id)) continue
      check(!a.writes.some((file) => b.writes.includes(file)))
    }
  const expected = [...ops, 'examples', 'qa', 'review'] as const
  check(
    nodes.size === expected.length &&
      sameWork(
        plan.nodes.map((n) => n.id),
        expected,
      ),
  )
  for (const id of expected) {
    const node = nodes.get(id)
    check(node && sameWork(node.writes, scope(id, files)))
    const i = ops.indexOf(id)
    const deps =
      id === 'review' ? ['qa'] : id === 'qa' ? [ops.at(-1), 'examples'] : i > 0 ? [ops[i - 1]] : []
    check(sameWork(node.needs, deps))
  }
  return plan
}
export function runningWork(run: IntakeRun) {
  return (
    run.status === 'planning' ||
    (!!run.workflow && ['running', 'gate', 'approved'].includes(run.workflow.status))
  )
}
export function readyTasks(run: IntakeRun) {
  const flow = run.workflow
  check(flow)
  const { attempts, plan } = flow
  const latest = (id: WorkTask) => [...attempts].reverse().find((a) => a.task === id)
  const qa = latest('qa')
  const finding = qa?.outcome?.verdict
  if (qa && (finding === 'logic' || finding === 'test_fault')) {
    // QA rounds count the shared allowance. Each writer keeps its own sequence.
    if (qa.number >= 1 + workLimits.repairs) return []
    const target =
      finding === 'test_fault' ? 'examples' : plan.nodes.find((n) => n.id === 'qa')?.needs[0]
    check(target)
    const writer = latest(target)
    check(writer)
    if (attempts.at(-1) === qa)
      return [{ task: target, number: writer.number + 1, parents: [qa.input] }]
    if (!writer.outcome) return []
    check(attempts.at(-1) === writer)
    return [{ task: 'qa' as const, number: qa.number + 1, parents: [writer.outcome.commit] }]
  }
  return plan.nodes.flatMap((node) => {
    if (latest(node.id)) return []
    const parents: string[] = []
    for (const id of node.needs) {
      const dep = latest(id)
      if (!dep?.outcome) return []
      parents.push(dep.outcome.commit)
    }
    return [{ task: node.id, number: 1, parents: parents.length ? parents : [run.sha] }]
  })
}
export function advanceWork(run: IntakeRun, step: WorkStep['step'], at: number) {
  const flow = run.workflow
  check(flow)
  if (step.kind === 'hold') {
    check(['running', 'gate', 'approved'].includes(flow.status))
    if (flow.status === 'approved' && step.reason === 'ambiguous') flow.pendingDelivery = true
    flow.status = 'paused'
    flow.reason = step.reason
    return
  }
  if (step.kind === 'delivered') {
    check(
      (flow.status === 'approved' || (flow.status === 'paused' && flow.pendingDelivery)) &&
        flow.gate?.candidate === step.candidate,
    )
    delete flow.pendingDelivery
    delete flow.reason
    flow.status = 'delivered'
    return
  }
  check(flow.status === 'running' && at >= flow.startedAt)
  const { attempts, plan } = flow
  if (step.kind === 'reserve') {
    const a = step.attempt
    check(
      attempts.filter((x) => !x.outcome).length < plan.parallel &&
        !attempts.some((x) => x.id === a.id),
    )
    check(
      readyTasks(run).some(
        (n) => n.task === a.task && n.number === a.number && sameWork(n.parents, a.parents),
      ),
    )
    if (a.parents.length === 1) check(a.input === a.parents[0])
    attempts.push({ ...a, startedAt: at })
  } else if (step.kind === 'finish') {
    const result = step.outcome
    const a = attempts.find((x) => x.id === result.id)
    check(a && !a.outcome && at >= a.startedAt)
    const review = a.task === 'review',
      qa = a.task === 'qa'
    check(!!result.turn === (flow.mode === 't3' && !qa))
    if (result.turn) {
      const turn = result.turn
      check(
        turn.threadId !== run.planning?.turn?.threadId && turn.runId !== run.planning?.turn?.runId,
      )
      check(
        turn.inputSha === a.input &&
          turn.startedAt <= turn.completedAt &&
          turn.startedAt >= a.startedAt &&
          turn.completedAt <= at,
      )
      check(
        !attempts.some(
          (x) =>
            x.outcome?.turn &&
            (x.outcome.turn.threadId === turn.threadId || x.outcome.turn.runId === turn.runId),
        ),
      )
    }
    if (result.checks) {
      check(qa)
      const { independent, generated } = result.checks
      check(
        result.verdict ===
          (independent === 1 ? 'logic' : generated === 1 ? 'test_fault' : 'passed'),
      )
    }
    if (qa || review) {
      check(result.commit === a.input)
      if (qa) {
        check(result.durationMs !== undefined && result.durationMs <= plan.seconds * 1000)
        check(
          result.verdict === 'passed'
            ? result.exit === 0
            : (result.verdict === 'logic' ||
                (result.verdict === 'test_fault' && !!plan.binding && !!result.checks)) &&
                result.exit === 1,
        )
      } else check(result.verdict === 'approved' || result.verdict === 'rejected')
    } else check(result.verdict === 'written' && result.commit !== a.input)
    if (!qa) check(result.durationMs === undefined && result.exit === undefined)
    check((result.verdict === 'rejected') === !!result.reason)
    a.finishedAt = at
    a.outcome = result
    if (
      result.verdict === 'rejected' ||
      ((result.verdict === 'logic' || result.verdict === 'test_fault') &&
        a.number === 1 + workLimits.repairs)
    ) {
      flow.status = 'paused'
      flow.reason = result.verdict === 'rejected' ? 'rejected' : 'exhausted'
    }
  } else {
    const review = attempts.at(-1)
    check(
      review?.task === 'review' &&
        review.outcome?.verdict === 'approved' &&
        review.input === step.gate.candidate,
    )
    check(attempts.every((a) => a.outcome) && step.gate.expiresAt === at + approvalLifetimeMs)
    flow.gate = step.gate
    flow.status = 'gate'
  }
}
