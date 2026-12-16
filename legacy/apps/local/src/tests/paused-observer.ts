// Process B holds its first, negative observation until A has seen the receipt.
import assert from 'node:assert/strict'
import { writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { ToyPeer, ToyRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { waitFor } from './task-barrier.js'
import { TaskService } from '../task.js'

const root = process.argv[2]
if (!root) throw new Error('Missing fixture')
const store = new Store(join(root, 'local.sqlite'), () => 2000)
try {
  const git = new ToyRepository(root)
  const peer = new ToyPeer(git)
  const inspect = peer.inspect.bind(peer)
  peer.inspect = (sha) => {
    assert.throws(() => inspect(sha), { code: 'ENOENT' })
    writeFileSync(join(root, 'missing'), '', { flag: 'wx' })
    waitFor(root, 'completed')
    return { status: 'unknown' }
  }
  const view = new TaskService(store.journal, git, peer).recover()
  assert.equal(view.events.at(-1)?.status, 'paused')
  writeFileSync(join(root, 'paused'), '', { flag: 'wx' })
} finally {
  store.close()
}
