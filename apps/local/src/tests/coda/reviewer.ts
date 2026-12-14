import { readFileSync } from 'node:fs'
import {
  ReviewReplyV1,
  ReviewRequestV1,
  type ReviewRequestV1 as Request,
} from '@forgecrade/contracts'
import { previewDigest, previewJson } from '@forgecrade/domain'
import { prlimit, runSandbox } from './fixture.js'

export function codaReviewer() {
  const script = readFileSync(new URL('./review-peer.js', import.meta.url), 'utf8')
  return {
    digest: previewDigest(script),
    async run(request: Request, signal: AbortSignal, lockFd: number) {
      const start = performance.now()
      const result = await runSandbox(
        [
          '--ro-bind',
          process.execPath,
          '/runtime/node',
          '--ro-bind-data',
          '3',
          '/review.mjs',
          ...prlimit,
          '/runtime/node',
          '/review.mjs',
        ],
        previewJson(ReviewRequestV1.parse(request)),
        signal,
        { fd3: script, lockFd },
      )
      if (result.stopped || result.code !== 0 || result.stderr.length) return null
      const value: unknown = JSON.parse(result.stdout.toString('utf8'))
      return {
        reply: ReviewReplyV1.safeParse(value),
        durationMs: Math.round(performance.now() - start),
      }
    },
  }
}
