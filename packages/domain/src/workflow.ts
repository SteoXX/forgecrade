import {
  approvalLifetimeMs,
  briefs,
  WorkPlan,
  type IntakeRun,
  type WorkTask,
  type WorkStep,
} from '@forgecrade/contracts'
import { Conflict } from './conflict.js'

function check(ok: unknown): asserts ok {
  if (!ok) throw new Conflict('Invalid workflow')
}
export const sameWork = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b)
export function briefFor(run: IntakeRun) {
  if (run.profile !== 'test' || run.pending || run.question.trim()) return
  const criterion = run.criteria.trim() || run.answers[0]?.answer.trim()
  return briefs.find((b) => b.request === run.request.trim() && b.criterion === criterion)
}
function scope(id: WorkTask) {
  switch (id) {
    case 'spaces':
    case 'upper':
      return ['index.mjs'] as const
    case 'examples':
      return ['index.test.mjs'] as const
    default:
      return []
  }
}
// Planner proposals are data. Only the coordinator grants roles, access and retries.
export function validateWork(run: IntakeRun, input: unknown) {
  const plan = WorkPlan.parse(input)
  const brief = briefFor(run)
  check(brief && plan.seconds === run.seconds)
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
  const expected = [...brief.ops, 'examples', 'qa', 'review'] as const
  check(nodes.size === expected.length)
  for (const id of expected) {
    const node = nodes.get(id)
    check(node && sameWork(node.writes, scope(id)))
    const ops: readonly WorkTask[] = brief.ops
    const i = ops.indexOf(id)
    const deps =
      id === 'review'
        ? ['qa']
        : id === 'qa'
          ? [brief.ops.at(-1), 'examples']
          : i > 0
            ? [brief.ops[i - 1]]
            : []
    check(sameWork(node.needs, deps))
  }
  return plan
}
export function proposeWork(run: IntakeRun) {
  const brief = briefFor(run)
  if (!brief) return
  const nodes: WorkPlan['nodes'] = []
  const add = (id: WorkTask, needs: WorkTask[]) => nodes.push({ id, needs, writes: [...scope(id)] })
  let previous: WorkTask | undefined
  for (const op of brief.ops) {
    add(op, previous ? [previous] : [])
    previous = op
  }
  check(previous)
  add('examples', [])
  add('qa', [previous, 'examples'])
  add('review', ['qa'])
  return validateWork(run, {
    parallel: run.priority === 'low' ? 1 : 2,
    seconds: run.seconds,
    nodes,
  })
}
export function runningWork(run: IntakeRun) {
  return !!run.workflow && ['running', 'gate', 'approved'].includes(run.workflow.status)
}
export function readyTasks(run: IntakeRun) {
  const flow = run.workflow
  check(flow)
  const { attempts, plan } = flow
  const latest = (id: WorkTask) => [...attempts].reverse().find((a) => a.task === id)
  const qa = latest('qa')
  const finding = qa?.outcome?.verdict === 'logic'
  if (finding) {
    const last = plan.nodes.find((n) => n.id === 'qa')?.needs[0]
    check(last)
    const fix = latest(last)
    check(fix)
    if (fix.number === qa.number)
      return qa.number < 3 ? [{ task: last, number: qa.number + 1, parents: [qa.input] }] : []
    if (!fix.outcome) return []
    return [{ task: 'qa' as const, number: qa.number + 1, parents: [fix.outcome.commit] }]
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
    flow.status = 'paused'
    flow.reason = step.reason
    return
  }
  if (step.kind === 'delivered') {
    check(flow.status === 'approved' && flow.gate?.candidate === step.candidate)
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
    if (qa || review) {
      check(result.commit === a.input)
      if (qa) {
        check(result.durationMs !== undefined && result.durationMs <= plan.seconds * 1000)
        check(
          result.verdict === 'passed'
            ? result.exit === 0
            : result.verdict === 'logic' && result.exit === 1,
        )
      } else check(result.verdict === 'approved' || result.verdict === 'rejected')
    } else check(result.verdict === 'written' && result.commit !== a.input)
    if (!qa) check(result.durationMs === undefined && result.exit === undefined)
    check((result.verdict === 'rejected') === !!result.reason)
    a.finishedAt = at
    a.outcome = result
    if (result.verdict === 'rejected' || (result.verdict === 'logic' && a.number === 3)) {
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
