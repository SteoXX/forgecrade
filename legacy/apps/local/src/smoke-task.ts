// Invoked only inside the disposable Linux namespace, with the synthetic app-server peer.
import assert from 'node:assert/strict'
import { readFileSync, writeFileSync, statSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
import { taskScope } from '@forgecrade/contracts'
import { isolatedT3, ToyRepository } from '@forgecrade/runtime'
import { Store, digest } from '@forgecrade/store'
import { TaskService } from './task.js'

async function smoke() {
  const signal = AbortSignal.timeout(45000)
  const runtime = isolatedT3(signal)
  const git = new ToyRepository('/fixture', signal)
  const store = new Store('/fixture/task.sqlite')
  try {
    const service = new TaskService(store.journal, git, runtime)
    const registered = service.command({ ...taskScope, op: 'register', key: 'register-toy' })
      .events[0]
    assert.ok(registered?.status === 'registered')
    const { baseSha } = registered
    if (process.argv[2] === 'register') return
    const start = { ...taskScope, op: 'start', key: 'start-toy', baseSha }
    const fingerprint = () => {
      const current = runtime.inspect(baseSha)
      assert.ok(current.status === 'completed')
      const name = current.binding.worktree
      const diff = git.diff(baseSha, name)
      const file = statSync(git.trees + '/' + name + '/evidence.txt', { bigint: true })
      return digest(JSON.stringify([current.binding, diff, String(file.ino), String(file.mtimeNs)]))
    }
    const proof = '/fixture/task.fingerprint'
    if (process.argv[2] === 'dispatch') {
      service.command(start)
      service.dispatch()
      for (let i = 0; i < 10; i++) {
        try {
          if (runtime.inspect(baseSha).status === 'completed') break
        } catch {
          /* poll read-only */
        }
        await delay(500)
      }
      writeFileSync(proof, fingerprint(), { flag: 'wx', mode: 0o600 })
      assert.equal(service.read().events.at(-1)?.status, 'dispatched')
      return
    }
    assert.equal(process.argv[2], 'recover')
    const view = service.recover()
    assert.equal(view.events.at(-1)?.status, 'awaiting_approval')
    assert.deepEqual(service.command(start), view)
    assert.deepEqual(service.recover(), view)
    assert.equal(fingerprint(), readFileSync(proof, 'utf8'))
    assert.equal(git.original(), baseSha)
    assert.equal(
      readFileSync('/fixture/provider-attempts.log', 'utf8').trim().split('\n').length,
      1,
    )
    console.log(
      'M2 isolated T3 restart passed. One turn, tests passed, same diff and pending approval, original clean.',
    )
  } finally {
    store.close()
  }
}
smoke().catch(() => {
  console.error(
    'M2 isolated check failed at ' +
      (process.argv[2] === 'recover' ? 'recovery' : 'setup or dispatch'),
  )
  process.exitCode = 1
})
