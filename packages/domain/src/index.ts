import { randomUUID } from 'node:crypto'
import {
  Run,
  canReconcile,
  approvalLifetimeMs,
  type Binding,
  type Decision,
  type EventKind,
  type Start,
} from '@forgecrade/contracts'

import { Conflict } from './conflict.js'
export { Conflict } from './conflict.js'
export type Observation =
  | { kind: 'uncertain' }
  | { kind: 'observed'; binding: Binding; status: 'running' | 'completed' | 'cancelled' | 'failed' }
export type Change = { run: Run; kind: EventKind }

export function requested(command: Start): Change {
  const { projectId, runId, task, baseSha } = command
  return {
    kind: 'requested',
    run: Run.parse({
      projectId,
      runId,
      task,
      baseSha,
      version: 1,
      status: 'queued',
      binding: null,
      approval: null,
    }),
  }
}
function next(
  run: Run,
  kind: EventKind,
  patch: Partial<Pick<Run, 'binding' | 'status' | 'approval'>>,
): Change {
  return { kind, run: Run.parse({ ...run, ...patch, version: run.version + 1 }) }
}

export function dispatch(run: Run): Change {
  if (run.status !== 'queued') throw new Conflict('Already dispatched')
  return next(run, 'dispatched', { status: 'running' })
}

export function observe(run: Run, observation: Observation, now: number): Change | null {
  if (!canReconcile(run.status)) throw new Conflict('Not reconcilable')
  if (
    observation.kind === 'uncertain' ||
    (run.binding &&
      (run.binding.threadId !== observation.binding.threadId ||
        run.binding.runtimeRunId !== observation.binding.runtimeRunId))
  ) {
    return run.status === 'paused' ? null : next(run, 'uncertain', { status: 'paused' })
  }
  const { binding, status } = observation
  if (run.binding && run.status === 'running' && status === 'running') return null
  if (status === 'completed') {
    return next(run, 'observed', {
      binding,
      status: 'awaiting_approval',
      approval: { id: randomUUID(), action: 'record-result', expiresAt: now + approvalLifetimeMs },
    })
  }
  return next(run, 'observed', { binding, status })
}

export function decide(run: Run, command: Decision, now: number): Change {
  const pending = run.approval
  if (
    run.status !== 'awaiting_approval' ||
    !pending ||
    command.projectId !== run.projectId ||
    command.runId !== run.runId ||
    command.baseSha !== run.baseSha ||
    command.approvalId !== pending.id ||
    command.action !== pending.action ||
    now < pending.expiresAt - approvalLifetimeMs ||
    now >= pending.expiresAt
  ) {
    throw new Conflict('Stale or mismatched approval')
  }
  return command.choice === 'approve'
    ? next(run, 'approved', { approval: null, status: 'completed' })
    : next(run, 'rejected', { approval: null, status: 'cancelled' })
}

export { checkDecision, type Transition } from './task.js'
export * from './plan.js'
export { projectState } from './intake.js'
export * from './workflow.js'
export * from './suggestion.js'
export * from './preview.js'
export { validateExecution } from './execution.js'
export { deliveryRef, evidenceDigest, validateDelivery } from './delivery.js'
