import { readFileSync } from 'node:fs'
import { snapshotFixture, startFixture, verifyFixture, verifyFailedWorktree } from './t3-thread.mjs'

const step = process.argv[2]
if (step === 'start') {
  startFixture()
} else if (step === 'verify') {
  console.log(JSON.stringify(verifyFixture(snapshotFixture())))
} else if (step === 'verify-fault' && process.argv[3]) {
  const observed: unknown = JSON.parse(readFileSync('/fixture/fault-observed.json', 'utf8'))
  verifyFailedWorktree(
    observed,
    readFileSync('/fixture/ext-checkpoints/fault', 'utf8'),
    process.argv[3],
  )
} else {
  throw new Error('Expected start, verify or verify-fault with a base SHA')
}
