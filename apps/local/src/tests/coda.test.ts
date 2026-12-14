import assert from 'node:assert/strict'
import childProcess, { spawnSync, type ChildProcess } from 'node:child_process'
import fs from 'node:fs'
import {
  appendFileSync,
  copyFileSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { syncBuiltinESMExports } from 'node:module'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { deflateSync } from 'node:zlib'
import {
  baseSha,
  canonical,
  digest,
  files,
  generate,
  git,
  gitBytes,
  localGitEnv,
} from './coda/fixture.js'
import { check, manifest, sandboxNode, visibleOutcome, type CheckId } from './coda/oracle.js'
import { commit, positive } from './coda/controls.js'
import { aggregate, diffSize } from './coda/measure.js'
import { namespacesAvailable } from './project-fixture.js'

function workspace(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-coda-'))
  t.after(() => rmSync(root, { force: true, recursive: true }))
  return root
}

let namespaces: boolean | undefined

function requiresSandbox(t: TestContext) {
  namespaces ??= namespacesAvailable()
  if (namespaces) return true
  t.skip('Requires Bubblewrap namespaces')
  return false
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
    const sha = positive(repo, caseId)
    const diff = diffSize(repo, baseSha, sha)
    assert.equal(diff.files, 6)
    assert.ok(diff.added > 0 && diff.removed > 0 && diff.patchBytes > 0)
    t.diagnostic(canonical({ candidateSha: sha, diff }))
    await t.test('runs the candidate checks in the sandbox', async (t) => {
      if (!requiresSandbox(t)) return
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
  })
}

test('Coda checks the exact commit in a read-only, network-isolated stage', async (t) => {
  if (!requiresSandbox(t)) return
  const root = workspace(t)
  const repo = join(root, 'isolation')
  generate(repo)
  positive(repo, 'q1')
  const file = join(repo, 'cli.mjs')
  const original = readFileSync(file, 'utf8')
  writeFileSync(
    file,
    `import assert from 'node:assert/strict'
import { readdirSync, writeFileSync } from 'node:fs'
import { networkInterfaces } from 'node:os'
assert.throws(() => writeFileSync('outside', ''), { code: 'EROFS' })
assert.deepEqual(readdirSync('.').sort(), ['cli.mjs', 'src'])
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
  const sealedResult = await check(repo, sha, 'q1', 'sealed')
  assert.equal(sealedResult.receipt.status, 'pass')
  assert.equal(git(repo, 'status', '--porcelain'), status)
  assert.equal(git(repo, 'rev-parse', ':cli.mjs'), staged)
  assert.equal(readFileSync(join(repo, 'untracked'), 'utf8'), 'synthetic local draft')
  assert.equal(git(repo, 'rev-parse', 'HEAD'), sha)
  t.diagnostic(canonical(stageResult))
  t.diagnostic(canonical(sealedResult))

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

test('Coda records a sandbox timeout', async (t) => {
  if (!requiresSandbox(t)) return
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
})

test('Coda aggregates failures and partial usage', (t) => {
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
  if (!requiresSandbox(t)) return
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

test('Coda CLI writes canonical JSON bytes without a trailing newline', async (t) => {
  const repo = join(workspace(t), 'repo')
  const cli = new URL('./coda/cli.js', import.meta.url)
  function reply(args: string[], code: number) {
    const result = spawnSync(process.execPath, [cli.pathname, ...args], {
      encoding: 'utf8',
      timeout: 15000,
      killSignal: 'SIGKILL',
    })
    assert.ifError(result.error)
    assert.equal(result.status, code)
    assert.equal(result.stderr, '')
    assert.equal(result.stdout, canonical(JSON.parse(result.stdout)), args[0])
  }
  reply(['generate', 'q1', repo], 0)
  reply(['manifest', 'q1'], 0)
  await t.test('sandbox check receipts use the same encoding', (t) => {
    if (!requiresSandbox(t)) return
    reply(['check', 'q1', repo, baseSha, 'legacy'], 0)
    reply(['check', 'q1', repo, baseSha, 'sealed'], 1)
  })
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
  if (!requiresSandbox(t)) return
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
  if (!requiresSandbox(t)) return
  const repo = join(workspace(t), 'abort')
  generate(repo)
  writeFileSync(join(repo, 'cli.mjs'), 'await new Promise(resolve => setTimeout(resolve, 60000))\n')
  const sha = commit(repo)
  const controller = new AbortController()
  const staging = () =>
    readdirSync(tmpdir()).filter((name) => name.startsWith('forgecrade-coda-check-'))
  const before = staging()
  const running = check(repo, sha, 'q1', 'sealed', controller.signal)
  let active: string[] = []
  const until = performance.now() + 5000
  while (!active.length && performance.now() < until) {
    await delay(10)
    active = staging().filter((name) => !before.includes(name))
  }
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

test('Coda never passes a visible suite that imports a test owned by another suite', async (t) => {
  if (!requiresSandbox(t)) return
  const repo = join(workspace(t), 'cross-suite')
  generate(repo)
  writeFileSync(
    join(repo, 'test/cli.test.mjs'),
    "import test from 'node:test'\ntest('synthetic imported test', () => {})\n",
  )
  appendFileSync(join(repo, 'src/select.mjs'), "\nimport '../test/cli.test.mjs'\n")
  const first = commit(repo)
  appendFileSync(join(repo, 'test/cli.test.mjs'), "\ntest('synthetic extra test', () => {})\n")
  const second = commit(repo)
  const checks = []
  for (const sha of [first, second]) {
    const unit = await check(repo, sha, 'q1', 'unit')
    const legacy = await check(repo, sha, 'q1', 'legacy')
    checks.push({ candidateSha: sha, unit: unit.receipt, legacy: legacy.receipt })
  }
  assert.notEqual(first, second)
  t.diagnostic(canonical(checks))
  assert.deepEqual(
    checks.map(({ unit, legacy }) => [unit.status, legacy.status]),
    [
      ['fail', 'fail'],
      ['fail', 'fail'],
    ],
  )
  assert.equal(checks[0]?.unit.suiteDigest, checks[1]?.unit.suiteDigest)
})

test('Coda reports an injected staging write error and removes the partial stage', async (t) => {
  if (!requiresSandbox(t)) return
  const repo = join(workspace(t), 'stage-error')
  generate(repo)
  const original = fs.writeFileSync
  let stage: string | undefined
  const mock = t.mock.method(fs, 'writeFileSync', (...args: Parameters<typeof original>) => {
    const [path] = args
    if (typeof path === 'string' && /\/forgecrade-coda-check-[^/]+\/src\/select\.mjs$/.test(path)) {
      stage = join(path, '../..')
      assert.equal(existsSync(join(stage, 'cli.mjs')), true)
      throw new Error('injected Coda staging error')
    }
    return original(...args)
  })
  syncBuiltinESMExports()
  try {
    const { receipt } = await check(repo, baseSha, 'q1', 'unit')
    assert.ok(stage)
    assert.equal(receipt.status, 'error')
    assert.equal(receipt.reason, 'staging_io')
    assert.equal(receipt.exitCode, null)
    assert.equal(existsSync(stage), false)
    t.diagnostic(canonical(receipt))
  } finally {
    mock.mock.restore()
    syncBuiltinESMExports()
  }
})

test('Coda rejects Git metadata that could read beyond the fixture root', async (t) => {
  const root = workspace(t)
  const sibling = join(root, 'outside')
  generate(sibling)
  const linked = join(root, 'linked')
  const alternates = join(root, 'alternates')
  const include = join(root, 'include')
  for (const repo of [linked, alternates, include]) generate(repo)
  renameSync(join(linked, '.git/objects'), join(root, 'unused-local-objects'))
  symlinkSync(join(sibling, '.git/objects'), join(linked, '.git/objects'))
  writeFileSync(
    join(alternates, '.git/objects/info/alternates'),
    join(sibling, '.git/objects') + '\n',
  )
  appendFileSync(
    join(include, '.git/config'),
    '[include]\n path = ' + join(sibling, '.git/config') + '\n',
  )
  const receipts = []
  for (const repo of [linked, alternates, include]) {
    receipts.push((await check(repo, baseSha, 'q1', 'legacy')).receipt)
  }
  assert.deepEqual(
    receipts.map(({ status, reason }) => [status, reason]),
    [
      ['error', 'invalid_snapshot'],
      ['error', 'invalid_snapshot'],
      ['error', 'invalid_snapshot'],
    ],
  )
  t.diagnostic(canonical(receipts))
})

test('Coda stops Git snapshot reads on cancellation and deadline', async (t) => {
  const repo = join(workspace(t), 'read-stop')
  generate(repo)
  const original = childProcess.spawn
  const children: ChildProcess[] = []
  let controller: AbortController | undefined = new AbortController()
  const mock = t.mock.method(childProcess, 'spawn', (...args: unknown[]) => {
    const [file, argv, options] = args
    if (file === '/usr/bin/git' || (Array.isArray(argv) && argv.includes('/usr/bin/git'))) {
      const reading: ChildProcess = Reflect.apply(original, childProcess, [
        '/usr/bin/sleep',
        ['60'],
        options,
      ])
      children.push(reading)
      if (controller) setImmediate(() => controller?.abort())
      return reading
    }
    return Reflect.apply(original, childProcess, args)
  })
  syncBuiltinESMExports()
  try {
    const cancelled = await check(repo, baseSha, 'q1', 'legacy', controller.signal)
    controller = undefined
    const timedOut = await check(repo, baseSha, 'q1', 'legacy')
    const [cancelledChild, timedOutChild] = children
    assert.ok(cancelledChild?.pid && timedOutChild?.pid)
    assert.equal(cancelled.receipt.reason, 'aborted')
    assert.equal(existsSync('/proc/' + cancelledChild.pid), false)
    assert.equal(timedOut.receipt.status, 'timeout')
    assert.equal(timedOut.receipt.reason, 'snapshot_timeout')
    assert.equal(existsSync('/proc/' + timedOutChild.pid), false)
    t.diagnostic(canonical([cancelled.receipt, timedOut.receipt]))
  } finally {
    for (const child of children) {
      if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL')
    }
    mock.mock.restore()
    syncBuiltinESMExports()
  }
})

test('Coda aborts a sandbox group even after its launcher has left pipes open', async (t) => {
  if (!requiresSandbox(t)) return
  const repo = join(workspace(t), 'group')
  generate(repo)
  const original = childProcess.spawn
  const controller = new AbortController()
  let worker: number | undefined
  let launcherProcess: ChildProcess | undefined
  function liveWorker() {
    if (!worker) return false
    try {
      return !/^State:\s+Z/m.test(readFileSync('/proc/' + worker + '/status', 'utf8'))
    } catch (error) {
      if (error instanceof Error && 'code' in error && error.code === 'ENOENT') return false
      throw error
    }
  }
  const mock = t.mock.method(childProcess, 'spawn', (...args: unknown[]) => {
    const [file, command, options] = args
    if (file !== '/usr/bin/bwrap' || !Array.isArray(command) || !command.includes(sandboxNode)) {
      return Reflect.apply(original, childProcess, args)
    }
    const launcher: ChildProcess = Reflect.apply(original, childProcess, [
      process.execPath,
      [
        '--input-type=module',
        '-e',
        `
        import { spawn } from 'node:child_process'
        const worker = spawn('/usr/bin/sleep', ['60'], { stdio: 'inherit' })
        worker.once('spawn', () => { process.stdout.write(String(worker.pid), () => process.exit()) })
      `,
      ],
      options,
    ])
    launcherProcess = launcher
    launcher.stdout?.once('data', (chunk: Buffer) => {
      worker = Number(chunk.toString('utf8'))
      if (launcher.exitCode !== null) controller.abort()
      else launcher.once('exit', () => controller.abort())
    })
    return launcher
  })
  syncBuiltinESMExports()
  const watchdog = setTimeout(() => {
    if (worker && liveWorker()) process.kill(worker, 'SIGKILL')
  }, 4500)
  try {
    const result = await check(repo, baseSha, 'q1', 'legacy', controller.signal)
    assert.ok(worker && launcherProcess)
    assert.equal(result.receipt.reason, 'aborted')
    assert.ok(result.receipt.durationMs !== null && result.receipt.durationMs < 4500)
    assert.equal(launcherProcess.stdout?.destroyed, true)
    assert.equal(launcherProcess.stderr?.destroyed, true)
    assert.equal(liveWorker(), false)
    t.diagnostic(canonical(result))
  } finally {
    clearTimeout(watchdog)
    if (worker && liveWorker()) process.kill(worker, 'SIGKILL')
    mock.mock.restore()
    syncBuiltinESMExports()
  }
})

test('Coda rejects readable Git objects that disagree with the claimed SHA and ancestry', async (t) => {
  if (!requiresSandbox(t)) return
  const root = workspace(t)
  const receipts = []
  function substitute(repo: string, type: 'commit' | 'tree', claimed: string, actual: string) {
    const body = gitBytes(repo, 'cat-file', type, actual)
    assert.notDeepEqual(gitBytes(repo, 'cat-file', type, claimed), body)
    const header = Buffer.from(type + ' ' + body.length + '\0')
    const target = join(repo, '.git/objects', claimed.slice(0, 2), claimed.slice(2))
    writeFileSync(target + '.synthetic', deflateSync(Buffer.concat([header, body])))
    renameSync(target + '.synthetic', target)
    assert.deepEqual(gitBytes(repo, 'cat-file', type, claimed), body)
  }
  for (const kind of ['commit', 'tree', 'subtree', 'ancestor'] as const) {
    const repo = join(root, kind)
    generate(repo)
    const source = join(repo, 'src/select.mjs')
    appendFileSync(source, '\n// synthetic original\n')
    let claimed = commit(repo)
    appendFileSync(source, '\n// synthetic alternate\n')
    const alternate = commit(repo)
    if (kind === 'commit') {
      const replacement = git(
        repo,
        'commit-tree',
        git(repo, 'rev-parse', alternate + '^{tree}'),
        '-p',
        baseSha,
        '-m',
        'Coda alternate',
      )
      substitute(repo, 'commit', claimed, replacement)
    } else if (kind === 'ancestor') {
      const tree = git(repo, 'rev-parse', baseSha + '^{tree}')
      const ancestor = git(repo, 'commit-tree', tree, '-m', 'Coda unrelated parent')
      claimed = git(repo, 'commit-tree', tree, '-p', ancestor, '-m', 'Coda unrelated candidate')
      assert.equal((await check(repo, claimed, 'q1', 'legacy')).receipt.reason, 'invalid_snapshot')
      const replacement = git(
        repo,
        'commit-tree',
        tree,
        '-p',
        baseSha,
        '-m',
        'Coda alternate parent',
      )
      substitute(repo, 'commit', ancestor, replacement)
    } else {
      const suffix = kind === 'tree' ? '^{tree}' : ':src'
      substitute(
        repo,
        'tree',
        git(repo, 'rev-parse', claimed + suffix),
        git(repo, 'rev-parse', alternate + suffix),
      )
    }
    const result = await check(repo, claimed, 'q1', 'legacy')
    assert.equal(result.receipt.candidateSha, claimed)
    receipts.push({ kind, ...result })
  }
  t.diagnostic(canonical(receipts))
  for (const { receipt, criteria } of receipts) {
    assert.equal(receipt.status, 'error')
    assert.equal(receipt.reason, 'invalid_snapshot')
    assert.equal(receipt.exitCode, null)
    assert.equal(receipt.passed, null)
    assert.deepEqual(criteria, [])
  }
})

test('Coda returns a cleanup error without discarding observed results', async (t) => {
  if (!requiresSandbox(t)) return
  const repo = join(workspace(t), 'cleanup')
  generate(repo)
  const original = fs.rmSync
  let stage: string | undefined
  const mock = t.mock.method(fs, 'rmSync', (...args: Parameters<typeof original>) => {
    const [path] = args
    if (typeof path === 'string' && /^forgecrade-coda-check-/.test(path.split('/').at(-1) ?? '')) {
      stage = path
      throw new Error('injected Coda cleanup error')
    }
    return original(...args)
  })
  syncBuiltinESMExports()
  try {
    const result = await check(repo, baseSha, 'q1', 'legacy')
    assert.ok(stage && existsSync(stage))
    assert.equal(result.receipt.status, 'error')
    assert.equal(result.receipt.reason, 'cleanup_io')
    assert.equal(result.receipt.exitCode, 0)
    assert.equal(result.receipt.passed, 2)
    assert.equal(result.receipt.total, 2)
    assert.deepEqual(result.criteria, [{ criterion: 'legacy', completed: 2, passed: 2, total: 2 }])
    t.diagnostic(canonical(result))
  } finally {
    mock.mock.restore()
    syncBuiltinESMExports()
    if (stage) original(stage, { recursive: true, force: true })
  }
})

test('Coda rejects a parent outside the Git ancestry block', async (t) => {
  const root = workspace(t)
  const repo = join(root, 'misplaced-parent')
  const other = join(root, 'other-object-store')
  generate(repo)
  generate(other)
  function writeObject(type: 'tree' | 'commit', input: Buffer | string) {
    const result = spawnSync(
      '/usr/bin/git',
      ['hash-object', '-t', type, '-w', '--stdin', '--literally'],
      {
        cwd: repo,
        env: localGitEnv,
        input,
        encoding: 'utf8',
        timeout: 5000,
      },
    )
    assert.ifError(result.error)
    assert.equal(result.status, 0)
    return result.stdout.trim()
  }
  const otherObjects = join(other, '.git/objects')
  const targetObjects = join(repo, '.git/objects')
  const originalEntries = readdirSync(otherObjects, { recursive: true }).sort()
  const redirection = { GIT_DIR: join(other, '.git'), GIT_OBJECT_DIRECTORY: otherObjects }
  const originalEnv = Object.entries(redirection).map(([key]) => [key, process.env[key]] as const)
  let tree: string
  let ancestor: string
  try {
    Object.assign(process.env, redirection)
    // The unrelated tree enumerates the base ID as an object, but the
    // malformed commit does not have the base as a Git parent.
    tree = writeObject(
      'tree',
      Buffer.concat([Buffer.from('100644 alias\0'), Buffer.from(baseSha, 'hex')]),
    )
    ancestor = writeObject(
      'commit',
      'tree ' +
        tree +
        '\nauthor Coda <coda@example.invalid> 1 +0000\n' +
        'committer Coda <coda@example.invalid> 1 +0000\nparent ' +
        baseSha +
        '\n\nSynthetic root\n',
    )
  } finally {
    for (const [key, value] of originalEnv) {
      if (value === undefined) delete process.env[key]
      else process.env[key] = value
    }
  }
  const written = [tree, ancestor].map((oid) => {
    const path = [oid.slice(0, 2), oid.slice(2)]
    return {
      target: existsSync(join(targetObjects, ...path)),
      other: existsSync(join(otherObjects, ...path)),
    }
  })
  t.diagnostic(canonical({ written }))
  assert.deepEqual(written, [
    { target: true, other: false },
    { target: true, other: false },
  ])
  assert.deepEqual(readdirSync(otherObjects, { recursive: true }).sort(), originalEntries)
  const tip = git(
    repo,
    'commit-tree',
    git(repo, 'rev-parse', baseSha + '^{tree}'),
    '-p',
    ancestor,
    '-m',
    'Coda unrelated candidate',
  )
  const listing = git(repo, 'rev-list', '--objects', '--no-object-names', tip).split('\n')
  assert.ok(listing.includes(baseSha))
  assert.throws(() => git(repo, 'merge-base', '--is-ancestor', baseSha, tip))
  await t.test('rejects the forged ancestry before candidate execution', async (t) => {
    if (!requiresSandbox(t)) return
    const result = await check(repo, tip, 'q1', 'legacy')
    assert.equal(result.receipt.status, 'error')
    assert.equal(result.receipt.reason, 'invalid_snapshot')
    assert.equal(result.receipt.exitCode, null)
    assert.deepEqual(result.criteria, [])
    t.diagnostic(canonical(result))
  })
})

test('Coda uses the terminal TAP footer even when visible tests emit diagnostic counters', async (t) => {
  if (!requiresSandbox(t)) return
  const repo = join(workspace(t), 'tap-footer')
  generate(repo)
  const misleadingFooter = [
    '1..2',
    'tests 2',
    'suites 0',
    'pass 2',
    'fail 0',
    'cancelled 0',
    'skipped 0',
    'todo 0',
    'duration_ms 0',
  ].join('\n')
  const results = []
  for (const [kind, extra] of [
    ['pass', "test('two', () => {}); test('three', () => {});"],
    ['skip', "test('skipped', { skip: true }, () => {});"],
    ['todo', "test('todo', { todo: true }, () => {});"],
    ['cancel', "test('cancelled', () => new Promise(() => {}));"],
    ['fail', "test('failed', () => { throw new Error('synthetic failure') });"],
  ] as const) {
    writeFileSync(
      join(repo, 'test/cli.test.mjs'),
      [
        "import test from 'node:test';",
        'console.log(' + JSON.stringify(misleadingFooter) + ');',
        "test('one', (t) => t.diagnostic('pass 2'));",
        extra,
      ].join('\n'),
    )
    const { receipt } = await check(repo, commit(repo), 'q1', 'cli')
    results.push({
      kind,
      status: receipt.status,
      exit: receipt.exitCode,
      passed: receipt.passed,
      total: receipt.total,
    })
  }
  t.diagnostic(canonical(results))
  assert.deepEqual(results, [
    { kind: 'pass', status: 'pass', exit: 0, passed: 3, total: 3 },
    { kind: 'skip', status: 'error', exit: 0, passed: null, total: null },
    { kind: 'todo', status: 'error', exit: 0, passed: null, total: null },
    { kind: 'cancel', status: 'error', exit: 1, passed: null, total: null },
    { kind: 'fail', status: 'fail', exit: 1, passed: 1, total: 2 },
  ])
})

test('Coda CLI starts without a system Node or sandbox and fails closed on check', (t) => {
  const root = workspace(t)
  const repo = join(root, 'repo')
  const oracle = new URL('./coda/oracle.js', import.meta.url)
  const cli = new URL('./coda/cli.js', import.meta.url)
  const stub = `
    import assert from 'node:assert/strict'
    import childProcess from 'node:child_process'
    import { syncBuiltinESMExports } from 'node:module'

    const [oracle, cli, unavailable, ...argv] = process.argv.slice(1)
    const { execFileSync, spawn } = childProcess
    let probes = 0
    childProcess.execFileSync = (file, ...args) => {
      if (['/usr/bin/node', '/usr/bin/bwrap', '/usr/bin/prlimit'].includes(file)) {
        probes++
        throw Object.assign(new Error('Synthetic missing binary'), { code: 'ENOENT' })
      }
      return execFileSync(file, ...args)
    }
    childProcess.spawn = (file, args, options) => {
      assert.equal(file, '/usr/bin/bwrap')
      return spawn(unavailable, args, options)
    }
    syncBuiltinESMExports()
    await import(oracle)
    assert.equal(probes, 0)
    process.argv = [process.execPath, cli, ...argv]
    await import(cli)
  `
  const call = (expected: number, ...args: string[]) => {
    const result = spawnSync(
      process.execPath,
      [
        '--input-type=module',
        '-e',
        stub,
        oracle.href,
        cli.href,
        join(root, 'missing-bwrap'),
        ...args,
      ],
      { encoding: 'utf8', timeout: 15000, killSignal: 'SIGKILL' },
    )
    assert.ifError(result.error)
    assert.equal(result.status, expected)
    assert.equal(result.stderr, '')
    return JSON.parse(result.stdout)
  }
  const created = call(0, 'generate', 'q1', repo)
  const declared = call(0, 'manifest', 'q1')
  assert.deepEqual(created, declared.case)
  assert.equal(created.baseSha, baseSha)
  assert.equal(declared.environment.node, process.version)
  assert.equal(declared.environment.bubblewrap, null)
  assert.equal(declared.environment.prlimit, null)
  const { receipt } = call(2, 'check', 'q1', repo, baseSha, 'legacy')
  assert.equal(receipt.status, 'error')
  assert.equal(receipt.candidateSha, baseSha)
  assert.equal(receipt.exitCode, null)
  assert.equal(receipt.passed, null)
})

test('Coda parses the pinned TAP summary independently of sandbox availability', () => {
  const diagnostics = 'TAP version 13\n# tests 200\n# pass 200\n# skipped 0\n'
  const footer =
    '1..3\n# tests 3\n# suites 0\n# pass 3\n# fail 0\n# cancelled 0\n# skipped 0\n# todo 0\n# duration_ms 12.5\n'
  assert.deepEqual(visibleOutcome(diagnostics + footer, 0), {
    status: 'pass',
    reason: null,
    exitCode: 0,
    passed: 3,
    total: 3,
  })
  const skipped = footer.replace('pass 3', 'pass 2').replace('skipped 0', 'skipped 1')
  assert.equal(visibleOutcome(diagnostics + skipped, 0).reason, 'unverified_tap')
  assert.equal(visibleOutcome(diagnostics + footer, 1).reason, 'unverified_tap')
  assert.equal(
    visibleOutcome(diagnostics + footer + '# trailing output\n', 0).reason,
    'unverified_tap',
  )
})

test('Coda executes an alternate launcher Node from its read-only sandbox mount', (t) => {
  if (!requiresSandbox(t)) return
  const root = workspace(t)
  const alternate = join(root, 'setup-node')
  copyFileSync(process.execPath, alternate)
  const repo = join(root, 'repo')
  generate(repo)
  const path = join(repo, 'cli.mjs')
  writeFileSync(
    path,
    `import assert from 'node:assert/strict'
import { readFileSync as readMounts } from 'node:fs'
assert.equal(process.execPath, ${JSON.stringify(sandboxNode)})
assert.ok(readMounts('/proc/self/mountinfo', 'utf8').split('\\n').some(line => {
  const columns = line.split(' ')
  return columns[4] === process.execPath && columns[5].split(',').includes('ro')
}))
` + readFileSync(path, 'utf8'),
  )
  const sha = commit(repo)
  const cli = new URL('./coda/cli.js', import.meta.url)
  const result = spawnSync(alternate, [cli.pathname, 'check', 'q1', repo, sha, 'legacy'], {
    encoding: 'utf8',
    timeout: 15000,
    killSignal: 'SIGKILL',
  })
  assert.ifError(result.error)
  assert.equal(result.status, 0, result.stdout)
  const { receipt } = JSON.parse(result.stdout)
  assert.equal(receipt.status, 'pass')
  assert.equal(receipt.passed, 2)
  t.diagnostic(canonical({ alternateRuntime: true, readOnlyMount: true, receipt }))
})
