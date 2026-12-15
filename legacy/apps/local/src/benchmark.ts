import assert from 'node:assert/strict'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { taskScope } from '@forgecrade/contracts'
import { InvoiceRepository, ToyPeer, ToyRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Planner } from './plan.js'
import { TaskService } from './task.js'

function atlas(store: Store, root: string) {
  const git = new ToyRepository(root)
  const task = new TaskService(store.journal, git, new ToyPeer(git))
  const registered = task.command({ ...taskScope, op: 'register', key: 'register-toy' }).events[0]
  assert.ok(registered?.status === 'registered')
  task.command({ ...taskScope, op: 'start', baseSha: registered.baseSha, key: 'start-toy' })
  const result = task.recover()
  assert.equal(result.events.at(-1)?.status, 'awaiting_approval')
  assert.equal(result.events.length, 5)
}

async function invoice(store: Store, root: string, limited: boolean) {
  const git = new InvoiceRepository(root)
  const planner = new Planner(store.plans, git)
  const plan = limited
    ? await planner.run('standard', { concurrency: 2, turns: 2, durationMs: 300000 })
    : await planner.run()
  assert.equal(plan.status, limited ? 'budget_exhausted' : 'awaiting_approval')
  assert.equal(plan.turns, limited ? 2 : 5)
  assert.equal(plan.reviews.length, plan.turns)
  assert.equal(
    plan.reviews.filter((r) => r.scope.pass && r.arithmetic.pass).length,
    limited ? 1 : 4,
  )
  assert.equal(plan.limit, limited ? 'turns' : undefined)
  assert.equal(git.target(), undefined)
}

async function benchmark() {
  for (const name of ['atlas', 'invoice', 'limited']) {
    const ms = []
    for (let i = 0; i < 3; i++) {
      const root = mkdtempSync(join(tmpdir(), 'forge-benchmark-'))
      try {
        const store = new Store(join(root, 'state.sqlite'))
        try {
          const start = performance.now()
          if (name === 'atlas') atlas(store, root)
          else await invoice(store, root, name === 'limited')
          ms.push(Math.round(performance.now() - start))
        } finally {
          store.close()
        }
      } finally {
        rmSync(root, { recursive: true })
      }
    }
    console.log(JSON.stringify({ name, ms, medianMs: ms.slice().sort((a, b) => a - b)[1] }))
  }
}

benchmark().catch(() => {
  console.error('Benchmark interrupted. Check the local fixture prerequisites.')
  process.exitCode = 1
})
