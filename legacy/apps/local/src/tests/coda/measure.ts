import { fullSha, gitBytes } from './fixture.js'

export function diffSize(repo: string, base: string, candidate: string) {
  if (!fullSha.test(base) || !fullSha.test(candidate)) throw new Error('Expected full diff SHAs')
  const args = [
    'diff',
    '--no-ext-diff',
    '--no-textconv',
    '--no-color',
    '--no-renames',
    '--diff-algorithm=myers',
    '--no-indent-heuristic',
    '--abbrev=7',
  ]
  const patch = gitBytes(repo, ...args, '-U3', base, candidate, '--')
  const numstat = gitBytes(repo, ...args, '--numstat', base, candidate, '--').toString('utf8')
  let added = 0
  let removed = 0
  let files = 0
  for (const row of numstat.trimEnd().split('\n').filter(Boolean)) {
    const match = /^(\d+)\t(\d+)\t/.exec(row)
    if (!match) throw new Error('Expected text diff')
    files++
    added += Number(match[1])
    removed += Number(match[2])
  }
  return { files, added, removed, patchBytes: patch.length }
}

type Measurement = number | null
export type Trial = {
  accepted: boolean
  wallMs: Measurement
  operatorMs: Measurement
  interventions: Measurement
  tokens: Measurement
  costMicros: Measurement
}
export function aggregate(trials: readonly Trial[]) {
  const started = trials.length
  const accepted = trials.filter((trial) => trial.accepted).length
  function measure(key: Exclude<keyof Trial, 'accepted'>) {
    const observed = trials
      .map((trial) => trial[key])
      .filter((value) => value !== null)
      .sort((a, b) => a - b)
    const observedTotal = observed.reduce((sum, value) => {
      if (!Number.isSafeInteger(value) || value < 0 || !Number.isSafeInteger(sum + value)) {
        throw new Error('Invalid measurement')
      }
      return sum + value
    }, 0)
    const complete = observed.length === started
    const middle = Math.floor(observed.length / 2)
    const upper = observed[middle]
    const lower = observed[middle - 1]
    return {
      observed: observed.length,
      observedTotal,
      total: complete ? observedTotal : null,
      perAccepted: complete && accepted ? observedTotal / accepted : null,
      min: observed[0] ?? null,
      max: observed.at(-1) ?? null,
      median:
        upper === undefined
          ? null
          : observed.length % 2 || lower === undefined
            ? upper
            : lower + (upper - lower) / 2,
      reason: complete ? (accepted ? null : 'no_acceptance') : 'missing_measurements',
    }
  }
  return {
    started,
    accepted,
    acceptanceRate: started ? accepted / started : null,
    measures: {
      wallMs: measure('wallMs'),
      operatorMs: measure('operatorMs'),
      interventions: measure('interventions'),
      tokens: measure('tokens'),
      costMicros: measure('costMicros'),
    },
  }
}
