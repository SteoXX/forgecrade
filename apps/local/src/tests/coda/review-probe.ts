import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { previewDigest, previewJson } from '@forgecrade/domain'
import type { ReviewProbeReceiptV1 } from '@forgecrade/contracts'
import { prlimit, readCommit, runSandbox, scriptDigest } from './fixture.js'

const runtime = '/runtime/node'
const files = ['cli.mjs', 'src/select.mjs', 'src/summary.mjs']
const args = ['cli.mjs', '--status', 'open']
const runner = scriptDigest(import.meta.url)

function probeInput(inputId: string) {
  return [{ id: inputId, owner: 'Lia', status: 'open', minutes: 3 }]
}

export function reviewOutputDigest(inputId: string, status: 'pass' | 'fail') {
  return previewDigest(
    previewJson(status === 'pass' ? { ids: [inputId], minutes: 3 } : { ids: [], minutes: 0 }),
  )
}

export function reviewProbeDigest(inputId: string) {
  return previewDigest(
    previewJson({
      id: 'review-id-filter',
      runner,
      files,
      args,
      input: probeInput(inputId),
      included: reviewOutputDigest(inputId, 'pass'),
      excluded: reviewOutputDigest(inputId, 'fail'),
    }),
  )
}

type Probe = Pick<
  ReviewProbeReceiptV1,
  'attemptId' | 'candidateSha' | 'inputId' | 'proposalDigest' | 'suiteDigest'
>
export async function runReviewProbe(
  repo: string,
  binding: Probe,
  signal: AbortSignal,
  guard: () => Promise<void>,
  lockFd: number,
): Promise<ReviewProbeReceiptV1> {
  const started = performance.now()
  const finish = () => ({
    ...binding,
    version: 1 as const,
    id: 'review-id-filter' as const,
    durationMs: Math.round(performance.now() - started),
  })
  let stage: string | undefined
  try {
    const snapshot = await readCommit(repo, binding.candidateSha, signal, lockFd)
    stage = mkdtempSync(join(tmpdir(), 'forgecrade-coda-review-probe-'))
    mkdirSync(join(stage, 'src'))
    for (const path of files) {
      const bytes = snapshot.get(path)
      if (!bytes) throw new Error('Missing Coda probe file')
      writeFileSync(join(stage, path), bytes)
    }
    await guard()
    const result = await runSandbox(
      [
        '--ro-bind',
        stage,
        '/check',
        '--chdir',
        '/check',
        '--ro-bind',
        process.execPath,
        runtime,
        ...prlimit,
        runtime,
        ...args,
      ],
      previewJson(probeInput(binding.inputId)),
      signal,
      { maxOutput: 4096, lockFd },
    )
    if (signal.aborted)
      return { ...finish(), status: 'timeout', exitCode: null, reason: 'deadline' }
    if (result.code !== 0 || result.stopped || result.stderr.length)
      return { ...finish(), status: 'error', exitCode: result.code, reason: 'sandbox_error' }
    try {
      const observed: unknown = JSON.parse(result.stdout.toString('utf8'))
      const outputDigest = previewDigest(previewJson(observed))
      if (outputDigest === reviewOutputDigest(binding.inputId, 'pass'))
        return { ...finish(), status: 'pass', exitCode: 0, outputDigest }
      if (outputDigest === reviewOutputDigest(binding.inputId, 'fail'))
        return { ...finish(), status: 'fail', exitCode: 0, outputDigest }
    } catch {
      // Only a completed protocol response can establish a counterexample.
    }
    return { ...finish(), status: 'error', exitCode: 0, reason: 'invalid_result' }
  } catch {
    return signal.aborted
      ? { ...finish(), status: 'timeout', exitCode: null, reason: 'deadline' }
      : { ...finish(), status: 'error', exitCode: null, reason: 'runner_error' }
  } finally {
    if (stage) rmSync(stage, { recursive: true, force: true })
  }
}
