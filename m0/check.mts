import { snapshotFixture, startFixture, verifyFixture } from './t3-thread.mjs'

const step = process.argv[2]
if (step === 'start') {
  startFixture()
} else if (step === 'verify') {
  console.log(JSON.stringify(verifyFixture(snapshotFixture())))
} else {
  throw new Error('Expected start or verify')
}
