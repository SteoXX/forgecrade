import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import type { Job, CandidateReview } from '@forgecrade/contracts'
import { replayPlan, type Plan } from '@forgecrade/domain'
import { InvoiceRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Planner } from '../plan.js'

function turn(id: string, inputSha: string) {
  return {
    projectId: 'invoice',
    threadId: id,
    runId: id,
    worktree: id,
    inputSha,
    startedAt: 1,
    completedAt: 2,
  }
}
class Controlled extends InvoiceRepository {
  calls = 0
  ended = true
  onReview = (_plan: Plan) => {}
  async terminal() {
    return this.ended
  }
  override async compute(_plan: Plan, job: Job) {
    return { net: '100', tax: '22', total: '122', summary: '0' }[job.task] + '\n'
  }
  override review(plan: Plan, job: Job) {
    const review = super.review(plan, job)
    return { ...review, turn: turn(job.task, this.reviewedInput(review.sha)) }
  }
  async reviewCandidate(
    plan: Plan,
    signal: AbortSignal,
    check: () => void,
  ): Promise<CandidateReview> {
    check()
    assert.equal(plan.turns, 4)
    assert.ok(plan.lease)
    this.calls++
    this.onReview(plan)
    if (!this.ended)
      await new Promise<void>((resolve) =>
        signal.addEventListener('abort', () => resolve(), { once: true }),
      )
    const { sha } = this.testedCandidate(plan)
    return { sha, turn: turn('review', sha), pass: true, tests: 'invoice-arithmetic' }
  }
}
function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'forge-review-'))
  const git = new Controlled(root)
  let now = 1000
  const store = new Store(join(root, 'state.sqlite'), () => now)
  t.after(() => {
    store.close()
    rmSync(root, { recursive: true })
  })
  const planner = new Planner(store.plans, git)
  return {
    git,
    planner,
    events: () => store.plans.events(),
    expire: () => {
      now += 9000
    },
  }
}
test('T3 reviewer needs a fourth turn before dispatch', async (t) => {
  const { git, planner, events } = fixture(t)
  const plan = await planner.run('standard', { concurrency: 2, turns: 3, durationMs: 60000 })
  assert.equal(plan.status, 'budget_exhausted')
  assert.equal(plan.limit, 'turns')
  assert.equal(git.calls, 0)
  assert.equal(replayPlan(events()).turns, 3)
})
test('T3 reviewer cannot publish late evidence after losing its lease', async (t) => {
  const { git, planner, events, expire } = fixture(t)
  git.onReview = expire
  const plan = await planner.run()
  assert.equal(plan.hold, 'expired')
  assert.equal(plan.candidate, undefined)
  assert.equal(replayPlan(events()).turns, 4)
  assert.equal(git.calls, 1)
})
test('T3 cancellation stays pending until the remote turn is terminal', async (t) => {
  const { git, planner, events } = fixture(t)
  git.ended = false
  git.onReview = (plan) =>
    planner.control({
      action: 'cancel',
      run: plan.seed.run,
      key: randomUUID(),
      actor: 'local-reviewer',
    })
  const pending = await planner.run()
  assert.equal(pending.status, 'cancelling')
  assert.equal(pending.hold, 'unconfirmed')
  const command = {
    project: 'invoice-toy',
    run: pending.seed.run,
    action: 'reconcile',
    key: randomUUID(),
  } as const
  assert.ok(planner.accept(command))
  assert.equal(planner.accept(command), false)
  assert.throws(() => planner.accept({ ...command, run: randomUUID() }), /Key conflict/)
  assert.equal((await planner.run()).status, 'cancelling')
  assert.equal(
    events().some((e) => e.kind === 'stopped'),
    false,
  )
  git.ended = true
  assert.equal((await planner.run()).status, 'cancelled')
  assert.equal(git.calls, 1)
  assert.equal(replayPlan(events()).turns, 4)
})
