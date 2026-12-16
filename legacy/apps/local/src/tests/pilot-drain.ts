// Test-only IPC barrier after the real sandbox check, before the service
// receives its outcome. No production timer, result substitution or retry.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { mock } from 'node:test'
import { PilotLocal } from '../pilot.js'

const check = PilotLocal.prototype.check
mock.method(
  PilotLocal.prototype,
  'check',
  async function (this: PilotLocal, ...args: Parameters<typeof check>) {
    const result = await check.apply(this, args)
    assert.equal(result.outcome, 'passed')
    const release = once(process, 'message', { signal: AbortSignal.timeout(30000) })
    process.send?.('check-completed')
    assert.deepEqual(await release.then(([value]) => value), 'persist')
    return result
  },
)
