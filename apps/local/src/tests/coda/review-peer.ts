import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'

// The deterministic peer receives just the review context on stdin. The
// runner mounts this executable read-only and gives it no project paths.
const request: unknown = JSON.parse(readFileSync(0, 'utf8'))
if (
  !request ||
  typeof request !== 'object' ||
  !('contextDigest' in request) ||
  typeof request.contextDigest !== 'string' ||
  !('context' in request) ||
  !request.context ||
  typeof request.context !== 'object' ||
  !('diff' in request.context) ||
  typeof request.context.diff !== 'string'
)
  throw new Error('Invalid review context')

let path = ''
let line = 0
const findings = []
for (const row of request.context.diff.split('\n')) {
  if (row.startsWith('+++ b/')) {
    path = row.slice(6)
    continue
  }
  const hunk = /^@@ -[0-9]+(?:,[0-9]+)? \+([0-9]+)/.exec(row)
  if (hunk) {
    line = Number(hunk[1])
    continue
  }
  if (
    row.startsWith('+') &&
    path === 'src/select.mjs' &&
    row.includes("job.id !== 'review-probe")
  ) {
    findings.push({
      criterion: 'status',
      path,
      line,
      lineDigest: createHash('sha256').update(row.slice(1)).digest('hex'),
      message: 'Il filtro esclude un ID valido indipendentemente dallo stato.',
    })
  }
  if (row.startsWith('+') || row.startsWith(' ')) line++
}
process.stdout.write(
  JSON.stringify({
    version: 1,
    contextDigest: request.contextDigest,
    verdict: findings.length ? 'veto' : 'approve',
    findings,
  }),
)
