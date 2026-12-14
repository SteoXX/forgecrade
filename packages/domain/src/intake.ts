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
  entry: { id: string; name: string; at: number },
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
        (data.action === 'result' || data.version === state.version),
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
          requireState(run.status !== 'checking')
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
        requireState(!!run && run.status === 'needs_input' && run.configuration === configuration)
        run.answers.push({ id: data.key, question: run.pending, answer: data.answer, at })
        run.pending = pending(run)
        if (!run.pending) run.status = 'ready'
        break
      }
      case 'authorize': {
        const run = runs.get(data.run)
        requireState(
          !!run &&
            run.status === 'ready' &&
            run.configuration === configuration &&
            run.sha === data.sha &&
            run.profile === data.profile &&
            state.profile === data.profile,
        )
        requireState(!Array.from(runs.values()).some((r) => r.status === 'checking'))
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
