// End a synthetic client between the peer write and the receipt transaction.
import { join } from 'node:path'
import { FixturePeer } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { project } from '../service.js'

const dir = process.argv[2]
if (!dir) throw new Error('Missing fixture directory')
const store = new Store(join(dir, 'test.sqlite'))
const run = store.request({
  projectId: project,
  runId: 'run-048',
  key: 'start-048',
  task: 'export-orders',
  baseSha: 'a'.repeat(40),
})
const claim = store.claim(run)
if (claim) {
  const peer = new FixturePeer(join(dir, 'peers'))
  peer.submit(claim, 'completed')
  process.exit(17)
}
store.close()
