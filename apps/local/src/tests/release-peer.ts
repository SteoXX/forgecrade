// Preloaded only by the isolated release smoke. Observe the actual entry into
// each local worker, including dispatches that never reach a commit or finish.
import { mock } from 'node:test'
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { WorkGit } from '../work-git.js'
import type { WorkAttempt } from '@forgecrade/contracts'

const checkout = WorkGit.prototype.checkout
mock.method(WorkGit.prototype, 'checkout', function (this: WorkGit, a: WorkAttempt) {
  process.send?.(a.id)
  return checkout.call(this, a)
})

if (process.env.RELEASE_TEST_DISAGREEMENT === '1') {
  const record = WorkGit.prototype.record
  mock.method(WorkGit.prototype, 'record', function (this: WorkGit, path: string, a: WorkAttempt) {
    if (a.task === 'examples' && a.number === 1) {
      const file = join(path, 'index.test.mjs')
      writeFileSync(file, readFileSync(file, 'utf8').replace('"  luna  blu "', '"  LuNa  blu "'))
    }
    return record.call(this, path, a)
  })
}
