import { readFileSync } from 'node:fs'
import { approvalLifetimeMs, IntegrationDecision } from '@forgecrade/contracts'
import { join } from 'node:path'
import { InvoiceRepository, ToyRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Planner } from '../plan.js'

const [, , root, point] = process.argv
if (!root) throw new Error('Missing fixture')
const decision =
  point === 'before-ref' || point === 'after-ref'
    ? IntegrationDecision.parse(JSON.parse(readFileSync(0, 'utf8')))
    : undefined
// Use the issuing fixture's fixed clock for decisions across processes.
const store = new Store(
  join(root, 'state.sqlite'),
  decision ? () => decision.gate.expiresAt - approvalLifetimeMs : Date.now,
)
const git = new InvoiceRepository(root)
function stop(): never {
  process.kill(process.pid, 'SIGKILL')
  throw new Error('Expected process exit')
}
if (decision) {
  const integrate = git.integrate.bind(git)
  git.integrate = (plan, now, owner) => {
    if (!owner) throw new Error('Expected decision owner')
    if (point === 'before-ref') stop()
    const result = integrate(plan, now, owner)
    if (!result || git.target() !== result) throw new Error('Missing publication')
    return stop()
  }
  new Planner(store.plans, git).decide(decision)
  throw new Error('Missed integration interruption')
}
if (point === 'seed') {
  const provision = ToyRepository.prototype.provision
  ToyRepository.prototype.provision = function () {
    provision.call(this)
    return stop()
  }
}
if (point === 'before') git.prepare = stop
const change = store.plans.change.bind(store.plans)
store.plans.change = (make) => {
  const result = change(make)
  if (point === 'reviewed' && result.appended && result.plan?.reviews.length) stop()
  return result
}
// The first result is a signal from a real worker. Stop before the
// coordinator can consume the message or commit the wave.
if (point === 'worker-result') {
  process.once('worker', (worker) => worker.prependOnceListener('message', stop))
}
const commit = git.commit.bind(git)
git.commit = (plan, job, ...args) => {
  commit(plan, job, ...args)
  if (point === 'partial' || (point === 'complete' && job.task === 'tax')) stop()
}
await new Planner(store.plans, git).run()
throw new Error('Missed interruption')
