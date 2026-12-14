import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import {
  appendFileSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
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
      const declared = manifest(caseId).suite.suites[checkId]
      if (sha === baseSha || checkId === 'legacy' || checkId === 'sealed') {
        assert.equal(result.receipt.suiteDigest, declared)
      } else {
        assert.notEqual(result.receipt.suiteDigest, declared)
      }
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
        { criterion: 'status', passed: 2, total: 3, completed: 3 },
        { criterion: 'empty', passed: 2, total: 2, completed: 2 },
        { criterion: 'usage', passed: 5, total: 5, completed: 5 },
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

test('Coda binds each visible receipt to the committed tests it ran', async (t) => {
  const root = workspace(t)
  const repo = join(root, 'first')
  const copy = join(root, 'second')
  generate(repo)
  generate(copy)
  const frozen = manifest('q1')
  const suiteDigest = async (repo: string, sha: string, id: 'unit' | 'cli') => {
    const { receipt } = await check(repo, sha, 'q1', id)
    assert.equal(receipt.status, 'pass')
    return receipt.suiteDigest
  }
  const baseUnit = await suiteDigest(repo, baseSha, 'unit')
  const baseCli = await suiteDigest(repo, baseSha, 'cli')
  const change = (repo: string) => {
    appendFileSync(join(repo, 'test/select.test.mjs'), '\n// synthetic unit edit\n')
    return commit(repo)
  }
  const sha = change(repo)
  const secondSha = change(copy)
  assert.equal(sha, secondSha)
  const changedUnit = await suiteDigest(repo, sha, 'unit')
  assert.notEqual(changedUnit, baseUnit)
  assert.equal(await suiteDigest(copy, secondSha, 'unit'), changedUnit)
  assert.equal(await suiteDigest(repo, sha, 'cli'), baseCli)
  appendFileSync(join(repo, 'test/cli.test.mjs'), '\n// synthetic CLI edit\n')
  const both = commit(repo)
  assert.notEqual(await suiteDigest(repo, both, 'cli'), baseCli)
  assert.equal(await suiteDigest(repo, both, 'unit'), changedUnit)
  assert.deepEqual(manifest('q1'), frozen)
})

test('Coda CLI writes canonical JSON bytes without a trailing newline', (t) => {
  const repo = join(workspace(t), 'repo')
  const cli = new URL('./coda/cli.js', import.meta.url)
  for (const [args, code] of [
    [['generate', 'q1', repo], 0],
    [['manifest', 'q1'], 0],
    [['check', 'q1', repo, baseSha, 'legacy'], 0],
    [['check', 'q1', repo, baseSha, 'sealed'], 1],
  ] as const) {
    const result = spawnSync(process.execPath, [cli.pathname, ...args], { encoding: 'utf8' })
    assert.equal(result.status, code)
    assert.equal(result.stderr, '')
    assert.equal(result.stdout, canonical(JSON.parse(result.stdout)), args[0])
  }
})

test('Coda rejects linked generation parents and nested or linked repository paths', async (t) => {
  const root = workspace(t)
  const repo = join(root, 'repo')
  const link = join(root, 'link')
  generate(repo)
  symlinkSync(repo, link)
  const actual = await Promise.all([
    check(join(repo, 'src'), baseSha, 'q1', 'legacy'),
    check(link, baseSha, 'q1', 'legacy'),
  ])
  const target = join(repo, 'forbidden')
  let accepted = false
  try {
    generate(join(link, 'forbidden'))
    accepted = true
  } catch {
    // The paths and absence of effects are asserted below.
  }
  assert.deepEqual(
    {
      receipts: actual.map(({ receipt }) => receipt.reason),
      accepted,
      created: existsSync(target),
    },
    { receipts: ['invalid_snapshot', 'invalid_snapshot'], accepted: false, created: false },
  )
})

test('Coda preserves observed criterion counts after a partial timeout', async (t) => {
  const repo = join(workspace(t), 'partial')
  generate(repo)
  positive(repo, 'q2')
  const path = join(repo, 'cli.mjs')
  writeFileSync(
    path,
    readFileSync(path, 'utf8').replace(
      'const args = process.argv.slice(2)',
      'if (jobs.length === 0) await new Promise(resolve => setTimeout(resolve, 60000))\n' +
        'const args = process.argv.slice(2)',
    ),
  )
  const result = await check(repo, commit(repo), 'q2', 'sealed')
  assert.equal(result.receipt.status, 'timeout')
  assert.equal(result.receipt.passed, 4)
  assert.equal(result.receipt.total, 9)
  assert.deepEqual(result.criteria, [
    { criterion: 'owner', passed: 3, total: 3, completed: 3 },
    { criterion: 'empty', passed: 1, total: 2, completed: 1 },
    { criterion: 'usage', passed: null, total: 4, completed: 0 },
  ])
  t.diagnostic(canonical(result))
})

test('Coda stops an active sandbox on abort and removes its staging directory', async (t) => {
  const repo = join(workspace(t), 'abort')
  generate(repo)
  writeFileSync(join(repo, 'cli.mjs'), 'await new Promise(resolve => setTimeout(resolve, 60000))\n')
  const sha = commit(repo)
  const controller = new AbortController()
  const staging = () =>
    readdirSync(tmpdir()).filter((name) => name.startsWith('forgecrade-coda-check-'))
  const before = staging()
  const running = check(repo, sha, 'q1', 'sealed', controller.signal)
  const active = staging().filter((name) => !before.includes(name))
  assert.equal(active.length, 1)
  const children = readFileSync('/proc/self/task/' + process.pid + '/children', 'utf8').trim()
  assert.match(children, /^\d+$/)
  controller.abort()
  const { receipt } = await running
  assert.equal(existsSync('/proc/' + children), false)
  assert.equal(receipt.reason, 'aborted')
  assert.equal(receipt.exitCode, null)
  for (const name of active) assert.equal(existsSync(join(tmpdir(), name)), false)
  const stopped = await check(repo, sha, 'q1', 'sealed', controller.signal)
  assert.equal(stopped.receipt.status, 'skipped')
  assert.equal(stopped.receipt.reason, 'aborted')
  t.diagnostic(canonical({ active: receipt, preaborted: stopped.receipt }))
})
