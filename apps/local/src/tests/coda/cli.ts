import { canonical, generate } from './fixture.js'
import { check, manifest } from './oracle.js'

async function main(args: string[]) {
  const [command, caseId, repo, sha, checkId] = args
  if (caseId !== 'q1' && caseId !== 'q2') throw new Error('Invalid case')
  if (command === 'manifest' && args.length === 2) {
    process.stdout.write(canonical(manifest(caseId)))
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
