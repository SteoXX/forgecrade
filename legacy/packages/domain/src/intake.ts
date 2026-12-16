import { openPlanning, finishPlanning, verifyConfirmation } from './suggestion.js'
import {
  advanceWork,
  clarifications,
  selectionIssue,
  runningWork,
  sameWork,
  validateWork,
} from './workflow.js'
import type { IntakeRun, ProjectEvent, ProjectView } from '@forgecrade/contracts'
import { Conflict } from './conflict.js'

function requireState(ok: boolean): asserts ok {
  if (!ok) throw new Conflict('Stale intake')
}
export const criteriaQuestion = 'Quale risultato osservabile conferma il completamento?'
function pending(run: IntakeRun) {
  const questions = [
    ...(!run.criteria.trim() ? [criteriaQuestion] : []),
    ...(run.question.trim() ? [run.question] : []),
  ]
  return questions[run.answers.length] ?? ''
}

// Version 1 is the immutable registration. Every command or outcome advances
// the project version, including changes to the execution policy.
export function projectState(
  entry: { id: string; name: string; at: number; root?: string; identity?: string },
  events: ProjectEvent[],
) {
  const state: Omit<ProjectView, 'branches'> = {
    id: entry.id,
    name: entry.name,
    version: 1,
    profile: 'intake',
    runs: [],
    audit: [{ version: 1, at: entry.at, kind: 'register' }],
  }
  let configuration = 1
  const runs = new Map<string, IntakeRun>()
  for (const { version, at, data } of events) {
    requireState(
      entry.id === data.project &&
        version === state.version + 1 &&
        (data.action === 'result' ||
          data.action === 'suggested' ||
          data.action === 'step' ||
          data.version === state.version ||
          (data.action === 'pause' && data.version < state.version)),
    )
    state.version = version
    const kind = data.action
    const id = 'run' in data ? data.run : data.action === 'start' ? data.key : undefined
    state.audit.push({ version, at, kind, ...(id && { run: id }) })
    switch (data.action) {
      case 'reset':
      case 'configure': {
        requireState(data.action === 'reset' || data.profile !== state.profile)
        for (const run of runs.values()) {
          requireState(run.status !== 'checking' && !runningWork(run))
          if (run.status === 'ready' || run.status === 'needs_input') run.status = 'superseded'
        }
        configuration = version
        state.profile = data.action === 'reset' ? 'intake' : data.profile
        break
      }
      case 'start': {
        requireState(data.profile === state.profile && !runs.has(data.key))
        const { branch, sha, request, criteria, priority, seconds, question, profile } = data
        const run: IntakeRun = {
          branch,
          sha,
          request,
          criteria,
          priority,
          seconds,
          question,
          profile,
          id: data.key,
          configuration,
          at,
          answers: [],
          status: 'ready',
          pending: '',
        }
        run.pending = pending(run)
        if (run.pending) run.status = 'needs_input'
        runs.set(run.id, run)
        break
      }
      case 'clarify': {
        const run = runs.get(data.run)
        requireState(
          !!run &&
            !run.planning &&
            !run.selection &&
            run.status === 'needs_input' &&
            run.configuration === configuration,
        )
        run.answers.push({ id: data.key, question: run.pending, answer: data.answer, at })
        run.pending = pending(run)
        if (!run.pending) {
          run.status = 'ready'
        }
        break
      }
      case 'suggest': {
        const run = runs.get(data.run)
        requireState(!!run && run.configuration === configuration && 'reservation' in data)
        requireState(
          !Array.from(runs.values()).some((r) => r.status === 'checking' || runningWork(r)),
        )
        openPlanning(entry, run, data, data.reservation, at)
        break
      }
      case 'cancelPlanner': {
        const run = runs.get(data.run)
        requireState(
          run?.status === 'planning' &&
            run.planning?.id === data.attempt &&
            run.configuration === configuration,
        )
        finishPlanning(
          run,
          {
            action: 'suggested',
            project: data.project,
            run: run.id,
            id: data.attempt,
            token: run.planning.token,
            context: run.planning.context,
            ...(run.planning.version === 2 && { verifiedAt: at }),
            result: { issue: 'cancelled' },
          },
          at,
        )
        break
      }
      case 'suggested': {
        const run = runs.get(data.run)
        requireState(!!run && run.configuration === configuration)
        finishPlanning(run, data, at)
        break
      }
      case 'compose': {
        const run = runs.get(data.run)
        requireState(
          !!run &&
            run.configuration === configuration &&
            run.profile === 'test' &&
            data.sha === run.sha &&
            !run.planning &&
            !run.proposal &&
            (run.status === 'ready' || (run.status === 'needs_input' && !!run.selection)) &&
            !pending(run),
        )
        if (!('resolution' in data)) throw new Conflict('Missing planner record')
        run.selection = data.selection
        const result = data.resolution
        if ('issue' in result) {
          const issue = selectionIssue(data.selection)
          // Older v2 journals asked for clarification on a whitespace-only input.
          const priorWhitespace =
            result.issue === 'example' && !issue && !data.selection.input.trim()
          requireState(priorWhitespace || result.issue === (issue ?? 'source'))
          run.pending = clarifications[result.issue]
          run.status = 'needs_input'
        } else {
          requireState(!!result.proposal.binding)
          run.pending = ''
          run.status = 'ready'
          run.proposal = validateWork(run, result.proposal, entry.id)
        }
        break
      }
      case 'launch': {
        const run = runs.get(data.run)
        requireState(
          !!run &&
            run.status === 'ready' &&
            run.sha === data.sha &&
            run.configuration === configuration &&
            run.profile === 'test' &&
            state.profile === run.profile,
        )
        requireState(
          !Array.from(runs.values()).some((r) => r.status === 'checking' || runningWork(r)),
        )
        verifyConfirmation(run, data)
        const plan = validateWork(run, data.plan, entry.id)
        if (!plan.binding && !run.proposal) run.proposal = plan
        requireState(data.mode === 'local' || !plan.binding || plan.binding.source === 'standard')
        requireState(sameWork(plan, run.proposal))
        run.workflow = {
          mode: data.mode,
          plan,
          attempts: [],
          launchVersion: version,
          startedAt: at,
          status: 'running',
        }
        run.status = 'workflow'
        break
      }
      case 'pause':
      case 'decide':
      case 'step': {
        const run = runs.get(data.run)
        requireState(
          !!run &&
            !!run.workflow &&
            (run.configuration === configuration ||
              (data.action === 'step' &&
                data.step.kind === 'delivered' &&
                run.workflow.pendingDelivery === true)),
        )
        if (data.action === 'step') advanceWork(run, data.step, at)
        else if (data.action === 'pause') {
          // Reservations can advance the journal between rendering and stopping this run.
          requireState(
            run.workflow.status === 'running' && data.version >= run.workflow.launchVersion,
          )
          advanceWork(run, { kind: 'hold', reason: 'stopped' }, at)
        } else {
          requireState(
            run.workflow.status === 'gate' &&
              sameWork(run.workflow.gate, data.gate) &&
              at < data.gate.expiresAt,
          )
          run.workflow.status = data.choice === 'approve' ? 'approved' : 'rejected'
        }
        break
      }
      case 'authorize': {
        const run = runs.get(data.run)
        requireState(
          !!run &&
            run.status === 'ready' &&
            run.configuration === configuration &&
            run.sha === data.sha &&
            !run.planning &&
            !run.selection &&
            run.profile === data.profile &&
            state.profile === data.profile,
        )
        requireState(
          !Array.from(runs.values()).some((r) => r.status === 'checking' || runningWork(r)),
        )
        run.status = 'checking'
        run.authorization = data.key
        break
      }
      case 'result': {
        const run = runs.get(data.run)
        requireState(!!run && run.status === 'checking' && run.authorization === data.authorization)
        const { exit, outcome, durationMs } = data.result
        if (outcome === 'passed' || outcome === 'failed')
          requireState(durationMs <= run.seconds * 1000)
        requireState(
          outcome === 'passed' ? exit === 0 : outcome === 'failed' ? exit > 0 : exit === -1,
        )
        run.status = data.result.outcome
        run.result = data.result
        break
      }
    }
  }
  state.runs = Array.from(runs.values()).reverse()
  return state
}
