import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { baseSha, canonical, digest, files, generate, git } from './coda/fixture.js'
import { check, manifest, type CheckId } from './coda/oracle.js'
import { commit, positive } from './coda/controls.js'
import { aggregate, diffSize } from './coda/measure.js'

function workspace(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-coda-'))
  t.after(() => rmSync(root, { force: true, recursive: true }))
  return root
}

test('Coda freezes equivalent independent bases and case manifests', (t) => {
  const root = workspace(t)
  const snapshots = ['one', 'two'].map((name) => {
    const repo = join(root, name)
    const sha = generate(repo)
    assert.equal(git(repo, 'remote'), '')
    assert.equal(git(repo, 'status', '--porcelain'), '')
    assert.deepEqual(readdirSync(repo).sort(), ['.git', 'cli.mjs', 'src', 'test'])
    return {
      sha,
      tree: git(repo, 'rev-parse', 'HEAD^{tree}'),
      hashes: Object.fromEntries(
        files.map((file) => [file, digest(readFileSync(join(repo, file)))]),
      ),
      q1: manifest('q1').case,
      q2: manifest('q2').case,
    }
  })
  const [first, second] = snapshots
  assert.ok(first && second)
  assert.deepEqual(first, second)
  assert.equal(first.sha, baseSha)
  assert.deepEqual(first.hashes, manifest('q1').fixtureHashes)
  assert.equal(first.q1.environmentDigest, first.q2.environmentDigest)
  assert.notEqual(first.q1.briefDigest, first.q2.briefDigest)
  assert.notEqual(first.q1.suiteDigest, first.q2.suiteDigest)
  const { brief, suite } = manifest('q1')
  assert.equal(first.q1.briefDigest, digest(canonical(brief)))
  assert.equal(first.q1.suiteDigest, digest(canonical(suite)))
  assert.notEqual(suite.suites.visible, suite.suites.sealed)
  assert.equal(canonical({ z: [1, { z: 2, a: 3 }], a: false }), '{"a":false,"z":[1,{"a":3,"z":2}]}')
  assert.throws(() => canonical({ z: 0.1 }))
  assert.throws(() => generate(join(root, 'one')))
  t.diagnostic(canonical(first))
})

for (const caseId of ['q1', 'q2'] as const) {
  test('Coda assesses base and multi-module control for ' + caseId, async (t) => {
    const root = workspace(t)
    const repo = join(root, 'correct')
    generate(repo)
    const report = async (sha: string, checkId: CheckId, passed: number, total: number) => {
      const result = await check(repo, sha, caseId, checkId)
      assert.equal(result.receipt.status, passed === total ? 'pass' : 'fail')
      assert.equal(result.receipt.suiteDigest, manifest(caseId).suite.suites[checkId])
      assert.equal(result.receipt.exitCode, passed === total ? 0 : 1)
      assert.equal(result.receipt.passed, passed)
      assert.equal(result.receipt.total, total)
      assert.equal(result.receipt.reason, passed === total ? null : 'assertions_failed')
      assert.equal(result.receipt.candidateSha, sha)
      t.diagnostic(canonical(result))
      return result
    }
    await report(baseSha, 'unit', 2, 2)
    await report(baseSha, 'cli', 2, 2)
    await report(baseSha, 'legacy', 2, 2)
    const total = caseId === 'q1' ? 10 : 9
    await report(baseSha, 'sealed', 0, total)
    const sha = positive(repo, caseId)
    const diff = diffSize(repo, baseSha, sha)
    assert.equal(diff.files, 6)
    assert.ok(diff.added > 0 && diff.removed > 0 && diff.patchBytes > 0)
    t.diagnostic(canonical({ candidateSha: sha, diff }))
    await report(sha, 'unit', 4, 4)
    await report(sha, 'cli', 3, 3)
    await report(sha, 'legacy', 2, 2)
    await report(sha, 'sealed', total, total)

    if (caseId === 'q1') {
      const wrong = join(root, 'wrong')
      generate(wrong)
      const wrongSha = positive(wrong, 'q1', true)
      const visible = await check(wrong, wrongSha, caseId, 'cli')
      const bad = await check(wrong, wrongSha, caseId, 'sealed')
      assert.equal(visible.receipt.status, 'pass')
      assert.deepEqual(bad.criteria, [
        { criterion: 'status', passed: 2, total: 3 },
        { criterion: 'empty', passed: 2, total: 2 },
        { criterion: 'usage', passed: 5, total: 5 },
      ])
      assert.equal(bad.receipt.status, 'fail')
      assert.equal(bad.receipt.exitCode, 1)
      assert.equal(bad.receipt.passed, 9)
      t.diagnostic(canonical(visible))
      t.diagnostic(canonical(bad))
    }
  })
}

test('Coda checks the exact commit in a read-only, network-isolated stage', async (t) => {
  const root = workspace(t)
  const repo = join(root, 'isolation')
  generate(repo)
  const file = join(repo, 'cli.mjs')
  const original = readFileSync(file, 'utf8')
  writeFileSync(
    file,
    `import assert from 'node:assert/strict'
import { readdirSync, writeFileSync } from 'node:fs'
import { networkInterfaces } from 'node:os'
assert.throws(() => writeFileSync('outside', ''), { code: 'EROFS' })
assert.deepEqual(readdirSync('.').sort(), ['cli.mjs', 'src', 'test'])
assert.ok(Object.keys(networkInterfaces()).every(name => name === 'lo'))
` + original,
  )
  const sha = commit(repo)
  writeFileSync(file, 'throw new Error("dirty working tree reached")\n')
  git(repo, 'add', '--', 'cli.mjs')
  writeFileSync(join(repo, 'untracked'), 'synthetic local draft')
  const status = git(repo, 'status', '--porcelain')
  const staged = git(repo, 'rev-parse', ':cli.mjs')
  const stageResult = await check(repo, sha, 'q1', 'legacy')
  assert.equal(stageResult.receipt.status, 'pass')
  assert.equal(git(repo, 'status', '--porcelain'), status)
  assert.equal(git(repo, 'rev-parse', ':cli.mjs'), staged)
  assert.equal(readFileSync(join(repo, 'untracked'), 'utf8'), 'synthetic local draft')
  assert.equal(git(repo, 'rev-parse', 'HEAD'), sha)
  t.diagnostic(canonical(stageResult))

  const unknown = await check(repo, 'f'.repeat(40), 'q1', 'legacy')
  assert.equal(unknown.receipt.reason, 'invalid_snapshot')
  assert.equal(unknown.receipt.exitCode, null)
  await assert.rejects(check(repo, 'HEAD', 'q1', 'legacy'), /full candidate SHA/)
  git(repo, 'add', '--', 'untracked')
  const extra = commit(repo)
  const invalid = await check(repo, extra, 'q1', 'sealed')
  assert.equal(invalid.receipt.status, 'error')
  assert.equal(invalid.receipt.reason, 'invalid_snapshot')
  t.diagnostic(canonical(invalid))
})

test('Coda records timeouts and aggregates failures with partial usage', async (t) => {
  const repo = join(workspace(t), 'timeout')
  generate(repo)
  writeFileSync(join(repo, 'cli.mjs'), 'await new Promise(resolve => setTimeout(resolve, 60000))\n')
  const slow = await check(repo, commit(repo), 'q2', 'sealed')
  assert.equal(slow.receipt.status, 'timeout')
  assert.equal(slow.receipt.reason, 'deadline')
  assert.equal(slow.receipt.passed, null)
  assert.equal(slow.receipt.total, 9)
  assert.equal(slow.receipt.exitCode, null)
  t.diagnostic(canonical(slow))

  const success = {
    accepted: true,
    wallMs: 60000,
    operatorMs: 900,
    interventions: 0,
    tokens: 11,
    costMicros: null,
  }
  const failure = {
    accepted: false,
    wallMs: 40000,
    operatorMs: 100,
    interventions: 1,
    tokens: null,
    costMicros: null,
  }
  const mixed = aggregate([failure, success])
  assert.equal(mixed.acceptanceRate, 0.5)
  assert.deepEqual(mixed.measures.wallMs, {
    observed: 2,
    observedTotal: 100000,
    total: 100000,
    perAccepted: 100000,
    min: 40000,
    max: 60000,
    median: 50000,
    reason: null,
  })
  assert.equal(mixed.measures.interventions.perAccepted, 1)
  assert.equal(mixed.measures.tokens.observedTotal, 11)
  assert.equal(mixed.measures.tokens.observed, 1)
  assert.equal(mixed.measures.tokens.perAccepted, null)
  assert.equal(mixed.measures.costMicros.reason, 'missing_measurements')
  const none = aggregate([failure])
  assert.equal(none.accepted, 0)
  assert.equal(none.measures.wallMs.total, 40000)
  assert.equal(none.measures.wallMs.perAccepted, null)
  assert.equal(none.measures.wallMs.reason, 'no_acceptance')
  assert.equal(aggregate([]).acceptanceRate, null)
  t.diagnostic(JSON.stringify({ mixed, none }))
})
