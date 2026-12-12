import {
  canReconcile,
  fixtureProject as project,
  fixtureRun,
  type Run,
  type Start,
} from '@forgecrade/contracts'
import { type FixturePeer, ThreadReader, type Scenario } from '@forgecrade/runtime'
import type { Store } from '@forgecrade/store'

export class FixtureService {
  private readonly reader: ThreadReader
  constructor(
    private readonly store: Store,
    private readonly peer: FixturePeer,
  ) {
    this.reader = new ThreadReader(peer)
  }
  start(input: unknown, scenario: Scenario = 'completed') {
    const run = this.store.request(input)
    const claimed = this.store.claim(run)
    if (!claimed) return this.refresh(this.store.get(run.projectId, run.runId) ?? run)
    try {
      this.peer.submit(claimed, scenario)
    } catch {
      // The durable marker already exists. Read the peer before making any decision.
    }
    return this.refresh(claimed)
  }
  refresh(run: Run) {
    let current = run
    // At most one fresh peer read after a version conflict. Never replay submit.
    for (let attempt = 0; attempt < 2 && canReconcile(current.status); attempt++) {
      const result = this.store.reconcile(current, this.reader.inspect(current))
      current = result.current
      if (!result.stale) break
    }
    return current
  }
}

export { project }
const samples: [string, Start['task'], Scenario][] = [
  [fixtureRun, 'export-orders', 'receipt-lost'],
  ['run-047', 'theme-tokens', 'interrupted'],
  ['run-046', 'verify-cache', 'failed'],
]
export function seed(service: FixtureService) {
  for (const [runId, task, scenario] of samples) {
    service.start(
      {
        projectId: project,
        runId,
        key: 'start-' + runId,
        task,
        baseSha: 'c8f73ab' + '0'.repeat(33),
      },
      scenario,
    )
  }
}
