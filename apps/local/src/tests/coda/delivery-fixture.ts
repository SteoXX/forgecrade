import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  DeliveryEvent,
  DecisionV1,
  ExecutionResultV1,
  PreviewContextV1,
  PreviewDigest,
  PreviewResponseV1,
  ReviewReplyV1,
  ReviewV1,
} from '@forgecrade/contracts'
import { deliveryRef, previewDigest, previewJson } from '@forgecrade/domain'
import { env } from '@forgecrade/runtime'
import { workspace } from '../../dag.js'
import { codaPlan, codaTape } from './dag-fixture.js'
import { codaDagAvailable, codaInputs } from './dag-profile.js'
import { baseSha, generate, git, gitBytes, prlimit, runSandbox, type CaseId } from './fixture.js'

const cli = fileURLToPath(new URL('../../cli.js', import.meta.url))
const peer = fileURLToPath(new URL('./review-peer.js', import.meta.url))

export async function reviewFile(context: string) {
  assert.ok(codaDagAvailable())
  const result = await runSandbox(
    [
      '--ro-bind',
      process.execPath,
      '/runtime/node',
      '--ro-bind',
      peer,
      '/review.mjs',
      ...prlimit,
      '/runtime/node',
      '/review.mjs',
    ],
    context,
    AbortSignal.timeout(5000),
  )
  assert.equal(result.stopped, null)
  assert.equal(result.code, 0)
  assert.equal(result.stderr.length, 0)
  return ReviewReplyV1.parse(JSON.parse(result.stdout.toString()))
}

export function cliCall(args: string[], expected = 0, preload?: string) {
  const result = cliProcess(args, preload)
  assert.equal(result.status, expected, result.stderr || result.stdout)
  const output: unknown = JSON.parse(result.stdout)
  return output
}

export function cliProcess(args: string[], preload?: string) {
  const result = spawnSync(
    process.execPath,
    ['--no-warnings', ...(preload ? ['--import', preload] : []), cli, ...args],
    { env, encoding: 'utf8', timeout: 55_000 },
  )
  assert.ifError(result.error)
  return result
}

export function deliveryReport(value: unknown) {
  assert.ok(
    value &&
      typeof value === 'object' &&
      'status' in value &&
      'events' in value &&
      'candidateSha' in value &&
      'decision' in value &&
      'evidenceDigest' in value &&
      'review' in value &&
      'reason' in value &&
      'planDigest' in value &&
      'corrections' in value &&
      typeof value.corrections === 'number' &&
      'reviews' in value &&
      typeof value.reviews === 'number',
  )
  assert.ok(Array.isArray(value.events))
  return {
    ...value,
    corrections: value.corrections,
    reviews: value.reviews,
    candidateSha: ExecutionResultV1.shape.candidateSha.parse(value.candidateSha),
    planDigest: PreviewDigest.parse(value.planDigest),
    evidenceDigest: PreviewDigest.nullable().parse(value.evidenceDigest),
    decision: DecisionV1.nullable().parse(value.decision),
    review: ReviewV1.nullable().parse(value.review),
    events: value.events.map((row: unknown, index) => {
      assert.ok(row && typeof row === 'object' && 'sequence' in row && row.sequence === index + 1)
      const { sequence, ...event } = row
      return { sequence, ...DeliveryEvent.parse(event) }
    }),
  }
}
export function treeSnapshot(root: string) {
  const walk = (path: string): unknown =>
    readdirSync(path, { withFileTypes: true })
      .sort((a, b) => (a.name < b.name ? -1 : 1))
      .map((entry) => {
        const file = join(path, entry.name)
        return [entry.name, entry.isDirectory() ? walk(file) : previewDigest(readFileSync(file))]
      })
  return previewDigest(previewJson(walk(root)))
}

export function startFixture(
  root: string,
  caseId: CaseId,
  variant: 'clean' | 'veto' | 'sealed-fail' = 'clean',
  start = true,
) {
  const origin = join(root, 'projects', 'Coda')
  const projects = join(root, 'projects')
  const state = join(root, 'state')
  mkdirSync(projects)
  assert.equal(generate(origin), baseSha)
  const preparedAt = performance.now()
  const key = { runId: 'offline-' + caseId, revision: 1 }
  const store = join(state, 'preview.sqlite')
  const target = [state, projects, key.runId, '1']
  const work = workspace(state, key)
  const repo = join(work, 'repo')
  const ref = deliveryRef(key)
  const log = join(repo, '.git', 'logs', ref)
  const data = (name: string, value: unknown) => {
    const path = join(root, name)
    writeFileSync(path, previewJson(value), { mode: 0o600 })
    return path
  }
  const { brief, manifest } = codaInputs(caseId, 'Coda', key)
  const briefPath = data('brief.json', brief)
  const manifestPath = data('manifest.json', manifest)
  const response = cliCall(['plan-preview-context', projects, briefPath, manifestPath])
  assert.ok(
    response &&
      typeof response === 'object' &&
      'context' in response &&
      'contextDigest' in response,
  )
  const context = PreviewContextV1.parse(response.context)
  const plan = codaPlan(context, caseId)
  const tape = codaTape(origin, plan, caseId)
  const select = tape.nodes[0]?.edits.find(({ path }) => path === 'src/select.mjs')
  assert.ok(select)
  const good = select.text
  if (variant === 'veto') {
    select.text = flawed(good, 1)
    for (const { reads } of tape.nodes) {
      for (const read of reads) {
        if (read.path === select.path) read.digest = previewDigest(select.text)
      }
    }
  }
  if (variant === 'sealed-fail') {
    const cliEdit = tape.nodes.flatMap(({ edits }) => edits).find(({ path }) => path === 'cli.mjs')
    assert.ok(cliEdit)
    cliEdit.text = cliEdit.text.replace('select(jobs, value)', 'select(jobs, value).reverse()')
  }
  const tapePath = data('tape.json', tape)
  const replyPath = data('plan.json', {
    version: 1,
    kind: 'proposal',
    contextDigest: response.contextDigest,
    plan,
  })
  const proposal = PreviewResponseV1.parse(
    cliCall(['plan-preview', state, projects, briefPath, manifestPath, replyPath]),
  )
  assert.equal(proposal.kind, 'proposal')
  const { planDigest } = proposal
  cliCall(['plan-preview-confirm', ...target, planDigest])
  // Preserve staged changes, a distinct draft, an untracked file and Git metadata.
  writeFileSync(join(origin, 'cli.mjs'), '// staged draft\n')
  git(origin, 'add', '--', 'cli.mjs')
  writeFileSync(join(origin, 'cli.mjs'), '// unstaged draft\n')
  writeFileSync(join(origin, 'notes.txt'), 'local fixture words\n')
  const original = treeSnapshot(origin)
  const startArgs = ['plan-run', ...target, planDigest, tapePath]
  const qa = start ? ExecutionResultV1.parse(cliCall(startArgs)) : undefined
  if (qa) assert.equal(qa.status, 'qa_passed')
  const verifyOrigin = () => {
    const digest = treeSnapshot(origin)
    assert.equal(digest, original)
    return digest
  }
  const refs = () =>
    git(repo, 'for-each-ref', '--format=%(refname) %(objectname)', 'refs/forgecrade/delivery')
  const empty = () => {
    assert.equal(refs(), '')
    assert.equal(existsSync(log), false)
    verifyOrigin()
  }
  const effect = (sha: string, decisionId: string) => {
    assert.equal(refs(), ref + ' ' + sha)
    const reflog = git(repo, 'reflog', 'show', '--format=%H %gs', ref)
    assert.equal(reflog, sha + ' forgecrade-' + decisionId)
    assert.equal(readFileSync(log, 'utf8').trimEnd().split('\n').length, 1)
    assert.equal(git(repo, 'show-ref', '--verify', '--hash', 'refs/heads/main'), baseSha)
    assert.equal(git(repo, 'status', '--porcelain', '--untracked-files=all'), '')
    verifyOrigin()
    return { ref, reflogDigest: previewDigest(reflog) }
  }
  const call = (command: string, args: string[] = [], expected = 0, preload?: string) =>
    cliCall([command, ...target, ...args], expected, preload)
  const review = async (sha: string) => {
    const context = reviewContext(sha)
    const file = data('review.json', await reviewFile(previewJson(context)))
    return deliveryReport(call('plan-review', [sha, file]))
  }
  const reviewContext = (sha: string) => {
    const context = call('plan-review-context', [sha])
    assert.ok(
      context &&
        typeof context === 'object' &&
        'kind' in context &&
        context.kind === 'review_context',
    )
    return context
  }
  const correct = (sha: string, id: string, text = good, expected = 0) => {
    const path = 'src/select.mjs'
    const before = previewDigest(gitBytes(repo, 'show', sha + ':' + path))
    const correction = data('correction.json', {
      version: 1,
      reviewAttemptId: id,
      edits: [{ path, text, before }],
    })
    return deliveryReport(call('plan-correct', [sha, correction], expected))
  }
  return {
    preparedAt,
    origin,
    original,
    projects,
    state,
    store,
    work,
    repo,
    ref,
    log,
    qa,
    target,
    key,
    verifyOrigin,
    refs,
    empty,
    effect,
    call,
    review,
    reviewContext,
    correct,
    data,
    good,
    startArgs,
    planDigest,
  }
}

export function flawed(text: string, cycle: number) {
  return text.replace(
    'job.status === status',
    "job.status === status && job.id !== 'review-probe-" + cycle + "'",
  )
}
