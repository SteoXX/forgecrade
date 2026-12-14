import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'

// The deterministic peer receives just the review context on stdin. The
// runner mounts this executable read-only and gives it no project paths.
// The host validates the request against the shared contract before launch.
// This executable has no project or journal mount and uses only Node built-ins.
const request: unknown = JSON.parse(readFileSync(0, 'utf8'))
if (
  !request ||
  typeof request !== 'object' ||
  !('attemptId' in request) ||
  typeof request.attemptId !== 'string' ||
  !('contextDigest' in request) ||
  typeof request.contextDigest !== 'string' ||
  !('context' in request) ||
  !request.context ||
  typeof request.context !== 'object' ||
  !('candidateSha' in request.context) ||
  typeof request.context.candidateSha !== 'string' ||
  !('diff' in request.context) ||
  typeof request.context.diff !== 'string' ||
  !('criteria' in request.context) ||
  !Array.isArray(request.context.criteria) ||
  !('checks' in request.context) ||
  !Array.isArray(request.context.checks)
)
  throw new Error('Invalid review request')
const candidate = request.context.candidateSha
const passed = new Set(
  request.context.checks.flatMap((check: unknown) =>
    check &&
    typeof check === 'object' &&
    'candidateSha' in check &&
    check.candidateSha === candidate &&
    'checkId' in check &&
    typeof check.checkId === 'string' &&
    'status' in check &&
    check.status === 'pass'
      ? [check.checkId]
      : [],
  ),
)
const criteria = request.context.criteria.flatMap((criterion: unknown) => {
  if (
    !criterion ||
    typeof criterion !== 'object' ||
    !('id' in criterion) ||
    typeof criterion.id !== 'string'
  )
    throw new Error('Invalid criterion')
  if (criterion.id === 'legacy') return passed.has('legacy') ? [criterion.id] : []
  return ['status', 'owner', 'usage', 'empty'].includes(criterion.id) && passed.has('sealed')
    ? [criterion.id]
    : []
})

let path = ''
let line = 0
const proposals = []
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
  const excluded = /job\.id !== '(review-probe-[A-Za-z0-9]{1,16})'/.exec(row)?.[1]
  if (row.startsWith('+') && path === 'src/select.mjs' && excluded && criteria.includes('status')) {
    proposals.push({
      criterion: 'status',
      path,
      line,
      lineDigest: createHash('sha256').update(row.slice(1)).digest('hex'),
      severity: 'blocking',
      inputId: excluded,
      message: 'Verificare che un lavoro aperto con questo ID sia incluso dal filtro per stato.',
      suggestion:
        'Se il controesempio fallisce, mantenere la selezione per stato anche per questo ID valido.',
    })
  }
  if (row.startsWith('+') || row.startsWith(' ')) line++
}
process.stdout.write(
  JSON.stringify({
    version: 1,
    attemptId: request.attemptId,
    contextDigest: request.contextDigest,
    candidateSha: candidate,
    criteria,
    proposals,
  }),
)
