import { join } from 'node:path'
import { InvoiceRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Planner } from '../plan.js'

const [, , root, point] = process.argv
if (!root) throw new Error('Missing fixture')
const store = new Store(join(root, 'state.sqlite'))
const git = new InvoiceRepository(root)
function stop(): never {
  process.kill(process.pid, 'SIGKILL')
  throw new Error('Expected process exit')
}
const compute = git.compute.bind(git)
git.compute = (plan, job, ...args) => {
  const result = compute(plan, job, ...args)
  if (point === 'computing' && job.task === 'tax') stop()
  return result
}
const commit = git.commit.bind(git)
git.commit = (plan, job, value) => {
  commit(plan, job, value)
  if (point === 'partial' || (point === 'complete' && job.task === 'tax')) stop()
}
await new Planner(store.plans, git).run()
throw new Error('Missed interruption')
