import { readFileSync } from 'node:fs'
import { PreviewContextV1, PreviewDigest } from '@forgecrade/contracts'
import { canonical, generate } from './fixture.js'
import { check, manifest } from './oracle.js'
import { codaInputs } from './dag-profile.js'
import { codaPlan, codaTape } from './dag-fixture.js'

async function main(args: string[]) {
  const [command, caseId, repo, sha, checkId] = args
  if (command === 'dag-review' && args.length === 2 && caseId) {
    const { reviewFile } = await import('./delivery-fixture.js')
    process.stdout.write(canonical(await reviewFile(readFileSync(caseId, 'utf8'))))
    return
  }
  if (caseId !== 'q1' && caseId !== 'q2') throw new Error('Invalid case')
  if (command === 'manifest' && args.length === 2) {
    process.stdout.write(canonical(manifest(caseId)))
  } else if (command === 'dag-input' && args.length === 5 && repo && sha && checkId) {
    process.stdout.write(
      canonical(codaInputs(caseId, checkId, { runId: repo, revision: Number(sha) })),
    )
  } else if (command === 'dag-proposal' && args.length === 4 && repo && sha) {
    const raw: unknown = JSON.parse(readFileSync(sha, 'utf8'))
    if (!raw || typeof raw !== 'object' || !('context' in raw) || !('contextDigest' in raw))
      throw new Error('Expected the preview context')
    const context = PreviewContextV1.parse(raw.context)
    if (context.case.caseId !== caseId) throw new Error('Invalid case binding')
    const plan = codaPlan(context, caseId)
    process.stdout.write(
      canonical({
        reply: {
          version: 1,
          kind: 'proposal',
          contextDigest: PreviewDigest.parse(raw.contextDigest),
          plan,
        },
        tape: codaTape(repo, plan, caseId),
      }),
    )
  } else if (command === 'generate' && args.length === 3 && repo) {
    generate(repo)
    process.stdout.write(canonical(manifest(caseId).case))
  } else if (
    command === 'check' &&
    args.length === 5 &&
    repo &&
    sha &&
    (checkId === 'unit' || checkId === 'cli' || checkId === 'legacy' || checkId === 'sealed')
  ) {
    const verdict = await check(repo, sha, caseId, checkId)
    process.stdout.write(canonical(verdict))
    process.exitCode = { pass: 0, fail: 1, timeout: 124, error: 2, skipped: 2 }[
      verdict.receipt.status
    ]
  } else {
    throw new Error('Invalid arguments')
  }
}

main(process.argv.slice(2)).catch(() => {
  console.error('Coda command failed')
  process.exitCode = 2
})
