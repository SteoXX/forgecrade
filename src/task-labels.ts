import type { TaskEvent } from '@forgecrade/contracts'

export const labels: Record<TaskEvent['status'], string> = {
  registered: 'Progetto registrato',
  queued: 'Task in coda',
  dispatched: 'Invio registrato',
  paused: 'Da riconciliare',
  testing: 'Verifica del worktree',
  failed: 'Verifica fallita',
  awaiting_approval: 'In attesa di decisione',
  invalidated: 'Evidenza non più valida',
  approved: 'Risultato approvato',
  rejected: 'Risultato rifiutato',
}
