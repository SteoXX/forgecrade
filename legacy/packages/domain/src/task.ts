import type { TaskEvent, TaskCommand } from '@forgecrade/contracts'
import { Conflict } from './conflict.js'

type Payload<T> = T extends TaskEvent ? Omit<T, 'sequence' | 'at'> : never
export type Transition = Payload<TaskEvent>

export function checkDecision(
  last: TaskEvent | undefined,
  command: Extract<TaskCommand, { op: 'decide' }>,
  now: number,
): Transition {
  if (
    last?.status !== 'awaiting_approval' ||
    now < last.at ||
    now >= last.gate.expiresAt ||
    JSON.stringify(last.gate) !== JSON.stringify(command.gate)
  )
    throw new Conflict('Stale or mismatched approval')
  return {
    status: command.choice === 'approve' ? 'approved' : 'rejected',
    approvalId: last.gate.id,
    actor: last.gate.actor,
  }
}
