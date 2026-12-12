import type { BrowserTask, TaskEvent } from '@forgecrade/contracts'

const labels: Record<Exclude<TaskEvent['status'], 'failed'>, string> = {
  registered: 'Progetto registrato',
  queued: 'Task in coda',
  dispatched: 'Invio registrato',
  paused: 'Da riconciliare',
  testing: 'Verifica del worktree',
  awaiting_approval: 'In attesa di decisione',
  invalidated: 'Evidenza non più valida',
  approved: 'Risultato approvato',
  rejected: 'Risultato rifiutato',
}

const failures = {
  runtime: 'Esecuzione fallita prima dei test',
  tests: 'Test del file fallito',
  isolation: 'Controllo di isolamento fallito',
}
export function taskLabel(event: BrowserTask['events'][number]) {
  return event.status === 'failed' ? failures[event.reason] : labels[event.status]
}
