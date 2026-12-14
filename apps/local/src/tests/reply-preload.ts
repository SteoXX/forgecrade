// Loaded only on the CLI child spawned by the explicit Minutes canary.
import { mock } from 'node:test'
import { instrument } from './reply-loss.js'

instrument(mock, '.forgecrade/m13', process.env.MINUTES_CANARY === 'first')
