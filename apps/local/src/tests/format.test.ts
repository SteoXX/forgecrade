import { test, type TestContext } from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { dirname, join } from 'node:path'
import { restore, snapshot } from '../archive.js'
import { histories, records } from '../archive-inventory.js'
import { tmpdir } from 'node:os'
import {
  existsSync,
  renameSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
  unlinkSync,
} from 'node:fs'
import { FormatCommand, formatBrief, formatRef } from '@forgecrade/contracts'
import { Planner } from '../plan.js'
import { inventory, Store } from '@forgecrade/store'
import { InvoiceRepository, env, gitOptions, type T3PlanPort } from '@forgecrade/runtime'
import { instrument, fingerprint } from './reply-loss.js'
import { FormatService } from '../format.js'
import { runTests, withStableDeliveryRef } from '../format-git.js'

const source = `export function formatMinutes(m) {
  return [Math.floor(m/60),m%60].map(n=>String(n).padStart(2,'0')).join(':')
}
`
const spec = `import test from 'node:test'
import assert from 'node:assert/strict'
import {formatMinutes} from './format.mjs'
test('minutes',()=>assert.equal(formatMinutes(65),'01:05'))
`
async function fixture(
  t: TestContext,
  fault?:
    | 'unchanged'
    | 'uncertain'
    | 'duplicate'
    | 'duplicate-run'
    | 'owned'
    | 'new-run'
    | 'veto'
    | 'legacy'
    | 'unstructured',
  runner: typeof runTests = async () => ({ exit: 0, output: 'synthetic', accepted: true }),
  testSource = spec,
) {
  const parent = mkdtempSync(join(tmpdir(), 'minutes-'))
  const root = join(parent, 'minutes')
  mkdirSync(root)
  t.after(() => rmSync(parent, { recursive: true, force: true }))
  const repo = join(root, 'repo')
  const git = (...args: string[]) =>
    execFileSync('git', [...gitOptions, ...args], { cwd: repo, env, encoding: 'utf8' }).trim()
  const calls: string[] = []
  const sessions = new Map<string, T3PlanPort>()
  function peer(dir: string) {
    const cached = sessions.get(dir)
    if (cached) return cached
    const worktrees = join(dir, 'trees')
    mkdirSync(worktrees, { recursive: true })
    let title = '',
      branch = '',
      sha = '',
      time = 0
    const role = dir.endsWith('inspect') ? 'inspect' : 'minutes'
    const worktreePath = join(worktrees, role)
    const port: T3PlanPort = {
      worktrees,
      interval: () => ({ startedAt: time, completedAt: time }),
      async cli(args, _signal, authorize) {
        if (args[1] === 'start') {
          assert.ok(authorize?.())
          calls.push(role)
          title = String(args[args.indexOf('--title') + 1])
          branch = String(args[args.indexOf('--branch') + 1])
          sha = String(args[args.indexOf('--worktree') + 1])
          git('worktree', 'add', '-q', '-b', branch, worktreePath, sha)
          if (role === 'minutes' && fault !== 'unchanged') {
            writeFileSync(join(worktreePath, 'format.mjs'), source)
            writeFileSync(join(worktreePath, 'format.test.mjs'), testSource)
          }
          time = Date.now()
          throw new Error('Dropped CLI response')
        }
        if (fault === 'uncertain' && title) throw new Error('Peer unavailable')
        const row = { title, threadId: role, projectId: 'test', latestRunId: role }
        if (args[1] === 'list' && title && (fault === 'owned' || fault === 'new-run')) {
          return JSON.stringify([
            { ...row, latestRunId: null },
            {
              ...row,
              title: 'Other',
              threadId: 'other',
              latestRunId: fault === 'owned' ? role : 'previous',
            },
          ])
        }
        if (args[1] === 'list' && title && fault === 'duplicate-run')
          return JSON.stringify([row, { ...row, threadId: 'other', title: 'Unrelated' }])
        if (args[1] === 'list' && title && fault === 'duplicate')
          return JSON.stringify([row, { ...row, title: 'Other thread', latestRunId: null }])
        if (args[1] === 'list') return JSON.stringify(title ? [row] : [])
        const verdict =
          fault === 'veto'
            ? 'REJECT ' + sha + ' TESTS'
            : fault === 'legacy'
              ? 'REJECT ' + sha
              : fault === 'unstructured'
                ? 'REJECT ' + sha + ' free text'
                : 'APPROVE ' + sha
        return JSON.stringify({
          thread: {
            ...row,
            branch,
            worktreePath,
            status: 'completed',
            model: 'gpt-6-luna',
            providerInstanceId: 'codex',
            runCount: 1,
            pendingRequestCount: 0,
          },
          messages: [
            {
              role: 'assistant',
              runId: role,
              text: role === 'minutes' ? 'DONE' : verdict,
            },
          ],
          error: null,
        })
      },
    }
    sessions.set(dir, port)
    return port
  }
  const service = () => new FormatService(root, new AbortController().signal, peer, runner)
  const current = service()
  const project = (await current.command({ action: 'register' })).project
  assert.ok(project)
  const start = { action: 'start', ...project, ...formatBrief } as const
  return {
    root,
    repo,
    git,
    calls,
    current,
    service,
    project,
    start,
    forgetHistory: () => sessions.clear(),
  }
}

for (const scenario of ['available', 'missing', 'unchanged'] as const)
  test('Minutes withholds the completed worker reply before receipt: ' + scenario, async (t) => {
    const { root, git, calls, current, service, project, start, forgetHistory } = await fixture(
      t,
      scenario === 'unchanged' ? 'unchanged' : undefined,
    )
    instrument(t.mock, root, true)
    await current.command(start)
    await current.wait()
    const prefix = join(root, 't3-receipts', project.run + '-minutes')
    assert.equal(current.view().status, 'paused')
    assert.ok(existsSync(prefix + '.intent') && existsSync(join(root, 'held')))
    assert.ok(!existsSync(prefix + '.receipt'))
    t.mock.restoreAll()
    instrument(t.mock, root, false)
    const restarted = service()
    if (scenario === 'missing') forgetHistory()
    await restarted.command({ action: 'reconcile', ...project })
    await restarted.wait()
    assert.deepEqual(calls, scenario === 'available' ? ['minutes', 'inspect'] : ['minutes'])
    assert.ok(!existsSync(join(root, 'blocked')))
    assert.equal(git('for-each-ref', formatRef), '')
    if (scenario !== 'available') {
      assert.equal(existsSync(join(root, 'observed')), scenario === 'unchanged')
      assert.equal(restarted.view().status, 'paused')
      assert.ok(!restarted.view().gate && !existsSync(prefix + '.receipt'))
    } else {
      assert.equal(restarted.view().status, 'review')
      const digest = fingerprint(JSON.parse(readFileSync(prefix + '.receipt', 'utf8')))
      for (const file of ['held', 'observed'])
        assert.equal(readFileSync(join(root, file), 'utf8'), digest)
    }
  })

test('Minutes peer recovers a missing receipt without repeating a turn or commit', async (t) => {
  const { root, git, calls, current, service, project, start, repo } = await fixture(t)
  const draft = readFileSync(join(repo, 'format.mjs'))
  await current.command(start)
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  assert.equal(git('for-each-ref', formatRef), '')
  const commits = git('rev-list', '--all')
  unlinkSync(join(root, 't3-receipts', project.run + '-minutes.receipt'))
  const restarted = service()
  assert.equal(restarted.view().status, 'paused')
  await restarted.command({ action: 'reconcile', ...project })
  await restarted.wait()
  assert.deepEqual(restarted.view().gate, gate)
  assert.deepEqual(calls, ['minutes', 'inspect'])
  await assert.rejects(() =>
    restarted.command({ ...gate, action: 'approve', candidate: project.base }),
  )
  assert.equal(git('for-each-ref', formatRef), '')
  const approve = { ...gate, action: 'approve' } as const
  assert.equal((await restarted.command(approve)).status, 'delivered')
  assert.equal((await service().command(approve)).status, 'delivered')
  assert.equal(git('rev-parse', formatRef), gate.candidate)
  assert.equal(git('rev-list', '--all'), commits)
  assert.equal(git('rev-parse', 'HEAD'), project.base)
  assert.deepEqual(readFileSync(join(repo, 'format.mjs')), draft)
  assert.equal(git('remote'), '')
  await assert.rejects(() => restarted.command({ ...gate, action: 'reject' }))
})

test('Minutes rejects other commands and changes outside the two files', async (t) => {
  const { root, git, current, start, calls } = await fixture(t)
  for (const extra of [{ command: 'node --version' }, { request: 'Other' }, { repo: 'different' }])
    assert.equal(FormatCommand.safeParse({ ...start, ...extra }).success, false)
  await assert.rejects(() => current.command({ ...start, base: '0'.repeat(40) }))
  assert.deepEqual(calls, [])
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  writeFileSync(join(root, 'minutes', 'trees', 'minutes', 'notes.txt'), 'draft')
  await assert.rejects(() => current.command({ ...gate, action: 'approve' }))
  assert.equal(git('for-each-ref', formatRef), '')
})

test('Minutes pauses on uncertain dispatch and never resends', async (t) => {
  const { current, start, calls, service, project } = await fixture(t, 'uncertain')
  await current.command(start)
  await current.wait()
  const restarted = service()
  await restarted.command({ action: 'reconcile', ...project })
  await restarted.wait()
  assert.equal(restarted.view().status, 'paused')
  assert.deepEqual(calls, ['minutes'])
})

test('Slow Minutes runner keeps the Invoice lease alive and filters output', async (t) => {
  if (
    spawnSync('bwrap', [
      '--unshare-all',
      '--ro-bind',
      '/usr',
      '/usr',
      '--symlink',
      'usr/lib',
      '/lib',
      '--symlink',
      'usr/lib64',
      '/lib64',
      '/usr/bin/true',
    ]).status !== 0
  ) {
    t.skip('Requires local Bubblewrap namespaces')
    return
  }
  const { current, start, repo, project, root } = await fixture(
    t,
    undefined,
    undefined,
    spec + '\nawait new Promise(resolve=>setTimeout(resolve,300))\n',
  )
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  const invoice = join(root, 'invoice')
  mkdirSync(invoice)
  let now = 1000
  const store = new Store(join(invoice, 'state.sqlite'), () => now)
  let renewed = false
  class ConcurrentInvoice extends InvoiceRepository {
    override async compute(...args: Parameters<InvoiceRepository['compute']>) {
      const value = await super.compute(...args)
      if (args[1].task === 'net') {
        now += 4100
        const result = await runTests(repo, gateSha)
        renewed =
          result.accepted &&
          result.output === '# tests 1 · # pass 1 · # fail 0' &&
          store.plans.events().some((event) => event.kind === 'heartbeat')
        now += 4100
      }
      return value
    }
  }
  const gateSha = gate.candidate
  try {
    const plan = await new Planner(store.plans, new ConcurrentInvoice(invoice)).run()
    assert.equal(renewed, true)
    assert.equal(plan.status, 'awaiting_approval')
  } finally {
    store.close()
  }
  assert.equal((await runTests(repo, project.base)).accepted, false)
})

test('Minutes rejection is final and the checkout remains dirty', async (t) => {
  const { current, start, git, repo, service } = await fixture(t)
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  assert.equal((await current.command({ ...gate, action: 'reject' })).status, 'rejected')
  await assert.rejects(() => current.command({ ...gate, action: 'approve' }))
  assert.equal(git('for-each-ref', formatRef), '')
  assert.equal(git('status', '--porcelain'), 'M format.mjs')
  writeFileSync(join(repo, 'format.mjs'), '// later draft\n')
  const historical = service().view()
  assert.equal(historical.status, 'rejected')
  assert.equal(historical.draftChanged, true)
  assert.equal(historical.gate, undefined)
  assert.equal(historical.evidence?.candidate, gate.candidate)
  git('add', 'format.mjs')
  git(
    '-c',
    'user.name=Fixture',
    '-c',
    'user.email=fixture@example.invalid',
    'commit',
    '-qm',
    'New draft',
  )
  assert.equal(service().view().status, 'rejected')
  assert.equal(service().view().draftChanged, true)
  assert.equal(service().view().gate, undefined)
})

test('Minutes detects edits within scope after review', async (t) => {
  const { current, start, root, git } = await fixture(t)
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  const before = current.view()
  writeFileSync(join(root, 'minutes', 'trees', 'minutes', 'format.mjs'), source + '// updated\n')
  const after = current.view()
  assert.equal(after.status, 'invalidated')
  assert.equal(after.gate, undefined)
  assert.deepEqual(after.evidence, before.evidence)
  assert.deepEqual(after.reviewer, before.reviewer)
  await assert.rejects(() => current.command({ ...gate, action: 'approve' }))
  assert.equal(git('for-each-ref', formatRef), '')
})

for (const fault of ['duplicate', 'duplicate-run'] as const)
  test('Minutes pauses for ' + fault + ' even under another title', async (t) => {
    const { current, start, calls, git } = await fixture(t, fault)
    await current.command(start)
    await current.wait()
    assert.equal(current.view().status, 'paused')
    assert.deepEqual(calls, ['minutes'])
    assert.equal(git('for-each-ref', formatRef), '')
  })

test('Minutes rechecks the persisted gate after yielding to the runner', async (t) => {
  let onTest = () => {}
  const { root, current, start, git } = await fixture(t, undefined, async () => {
    await Promise.resolve()
    onTest()
    return { exit: 0, output: 'synthetic', accepted: true }
  })
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  onTest = () =>
    writeFileSync(
      join(root, 'gate.json'),
      JSON.stringify({ ...gate, expiresAt: gate.expiresAt - 1 }),
    )
  await assert.rejects(current.command({ ...gate, action: 'approve' }))
  assert.equal(git('for-each-ref', formatRef), '')
})

test('Minutes keeps evidence while observing an unconfirmed decision without publishing', async (t) => {
  const { current, start, service, root, project, git, calls } = await fixture(t)
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  const approve = { ...gate, action: 'approve' } as const
  writeFileSync(join(root, 'decision.json'), JSON.stringify({ ...approve, at: Date.now() }))
  const restart = service()
  const observed = await restart.command({
    ...project,
    action: 'observe',
    candidate: gate.candidate,
  })
  assert.equal(observed.status, 'uncertain')
  assert.deepEqual(observed.project, project)
  assert.equal(observed.evidence?.candidate, gate.candidate)
  assert.equal(observed.reviewer?.inputSha, gate.candidate)
  assert.equal(observed.gate, undefined)
  assert.equal((await restart.command(approve)).status, 'uncertain')
  await assert.rejects(restart.command({ ...project, action: 'reconcile' }))
  assert.equal(git('for-each-ref', formatRef), '')
  assert.deepEqual(calls, ['minutes', 'inspect'])
})

test('Minutes needs readable commit, tree and both blobs at the delivered SHA', async (t) => {
  const { current, start, service, project, git, repo } = await fixture(t)
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  const approved = await current.command({ ...gate, action: 'approve' })
  assert.equal(approved.status, 'delivered')
  const objects = ['', '^{tree}', ':format.mjs', ':format.test.mjs'].map((suffix) =>
    git('rev-parse', gate.candidate + suffix),
  )
  const reflog = git('reflog', 'show', formatRef)
  for (const id of objects) {
    const path = join(repo, '.git', 'objects', id.slice(0, 2), id.slice(2))
    renameSync(path, path + '.saved')
    try {
      const observed = await service().command({
        ...project,
        action: 'observe',
        candidate: gate.candidate,
      })
      assert.equal(observed.status, 'uncertain')
      assert.deepEqual(observed.evidence, approved.evidence)
      assert.equal(observed.gate, undefined)
    } finally {
      renameSync(path + '.saved', path)
    }
    assert.equal(service().view().status, 'delivered')
    assert.equal(git('reflog', 'show', formatRef), reflog)
  }
})

test('Minutes pauses when detail claims another thread’s run and never resends', async (t) => {
  const { root, project, current, start, service, calls } = await fixture(t, 'owned')
  await current.command(start)
  await current.wait()
  assert.equal(current.view().status, 'paused')
  const restarted = service()
  await restarted.command({ ...project, action: 'reconcile' })
  await restarted.wait()
  assert.equal(restarted.view().status, 'paused')
  assert.equal(existsSync(join(root, 't3-receipts', project.run + '-minutes.receipt')), false)
  assert.deepEqual(calls, ['minutes'])
})

test('Minutes accepts an unclaimed run first seen in the detail', async (t) => {
  const { current, start, calls } = await fixture(t, 'new-run')
  await current.command(start)
  await current.wait()
  assert.equal(current.view().status, 'review')
  assert.deepEqual(calls, ['minutes', 'inspect'])
})

for (const fault of ['veto', 'legacy'] as const)
  test('Minutes retains final ' + fault + ' rejection across restart', async (t) => {
    const { current, start, service, calls, project, git } = await fixture(t, fault)
    await current.command(start)
    await current.wait()
    const restart = service()
    const observed = restart.view()
    assert.equal(observed.status, 'failed')
    assert.equal(observed.reason, fault === 'veto' ? 'TESTS' : undefined)
    assert.equal(observed.reviewer?.inputSha, observed.evidence?.candidate)
    assert.equal(observed.gate, undefined)
    await assert.rejects(restart.command({ ...project, action: 'reconcile' }))
    assert.deepEqual(calls, ['minutes', 'inspect'])
    assert.equal(git('for-each-ref', formatRef), '')
  })

test('Minutes never stores arbitrary review text as a receipt', async (t) => {
  const { current, start, root, project } = await fixture(t, 'unstructured')
  await current.command(start)
  await current.wait()
  assert.equal(current.view().status, 'paused')
  assert.equal(existsSync(join(root, 't3-receipts', project.run + '-inspect.receipt')), false)
})

test('Minutes rechecks the publication and its attribution after reading objects', async (t) => {
  const { current, start, repo, project } = await fixture(t)
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  assert.equal((await current.command({ ...gate, action: 'approve' })).status, 'delivered')
  for (const relative of [formatRef, 'logs/' + formatRef]) {
    const path = join(repo, '.git', relative)
    let read = false
    try {
      assert.throws(() =>
        withStableDeliveryRef(repo, project.run, gate.candidate, () => {
          renameSync(path, path + '.saved')
          read = true
        }),
      )
      assert.equal(read, true)
    } finally {
      if (read) renameSync(path + '.saved', path)
    }
  }
  assert.equal(current.view().status, 'delivered')
})

test('Minutes distinguishes a later draft from the delivered commit', async (t) => {
  const { current, start, repo, service, git } = await fixture(t)
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  const result = await current.command({ ...gate, action: 'approve' })
  assert.equal(result.status, 'delivered')
  assert.equal(result.draftChanged, undefined)
  writeFileSync(join(repo, 'format.mjs'), '// next local edit\n')
  const view = service().view()
  assert.equal(view.status, 'delivered')
  assert.equal(view.draftChanged, true)
  assert.equal(view.evidence?.candidate, gate.candidate)
  assert.equal(git('rev-parse', formatRef), gate.candidate)
})

test('offline history verifies Invoice, Minutes receipts and the isolated toy together', async (t) => {
  const { snapshot, restore } = await import('../archive.js')
  const { dirname } = await import('node:path')
  const { ToyRepository, ToyPeer } = await import('@forgecrade/runtime')
  const { taskScope, destination } = await import('@forgecrade/contracts')
  const { TaskService } = await import('../task.js')
  const { root, current, start, project, calls } = await fixture(t)
  const parent = dirname(root)
  const state = new Store(join(parent, 'state.sqlite'))
  const toy = join(parent, 'toy'),
    invoice = join(parent, 'invoice')
  mkdirSync(toy)
  mkdirSync(invoice)
  const git = new ToyRepository(toy)
  const task = new TaskService(state.journal, git, new ToyPeer(git))
  const planner = new Planner(state.plans, new InvoiceRepository(invoice))
  let integrated: string | undefined
  try {
    task.command({ ...taskScope, key: 'register-history', op: 'register' })
    task.command({ ...taskScope, key: 'start-history', op: 'start', baseSha: git.original() })
    assert.equal(task.recover().events.at(-1)?.status, 'awaiting_approval')
    const plan = await planner.run()
    assert.ok(plan.gate)
    integrated = planner.decide({ gate: plan.gate, choice: 'approve' }).integratedSha
    assert.ok(integrated)
  } finally {
    state.close()
  }
  await current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  assert.equal((await current.command({ ...gate, action: 'approve' })).status, 'delivered')
  const copy = snapshot(parent)
  assert.equal(copy.repositories, 3)
  unlinkSync(join(root, 't3-receipts', project.run + '-inspect.receipt'))
  assert.throws(() => snapshot(parent))
  const report = restore(parent, copy.digest)
  assert.equal(report.receipts, 2)
  const rootCopy = join(parent, 'restored', report.folder)
  for (const [area, ref, sha] of [
    ['invoice', destination, integrated],
    ['minutes', formatRef, gate.candidate],
    ['toy', 'refs/heads/' + taskScope.branch, git.original()],
  ] as const) {
    const found = execFileSync('git', ['rev-parse', ref], {
      cwd: join(rootCopy, area, 'repo.git'),
      env,
      encoding: 'utf8',
    }).trim()
    assert.equal(found, sha)
  }
  assert.deepEqual(calls, ['minutes', 'inspect'])
})

function minutesCopy(root: string) {
  const parent = dirname(root)
  new Store(join(parent, 'state.sqlite')).close()
  const report = restore(parent, snapshot(parent).digest)
  const target = join(parent, 'restored', report.folder)
  const bare = join(target, 'minutes', 'repo.git')
  const git = (...args: string[]) =>
    execFileSync('git', [...gitOptions, ...args], { cwd: bare, env, encoding: 'utf8' }).trim()
  const data = records.parse(JSON.parse(readFileSync(join(target, 'records.json'), 'utf8')))
  return { report, target, git, bare, data }
}

for (const action of ['approve', 'reject'] as const)
  test('Minutes archives only the historical draft after ' + action, async (t) => {
    const { root, repo, project, current, start, git } = await fixture(t)
    await current.command(start)
    await current.wait()
    const gate = current.view().gate
    assert.ok(gate)
    await current.command({ ...gate, action })
    const draft = join(repo, 'format.mjs')
    writeFileSync(draft, '// next local draft\n')
    git('add', 'format.mjs')
    git(
      '-c',
      'user.name=Fixture',
      '-c',
      'user.email=fixture@example.invalid',
      'commit',
      '-qm',
      'New local draft',
    )
    const later = git('rev-parse', 'HEAD')
    writeFileSync(draft, '// unsaved changes\n')
    const original = () => [
      git('show-ref'),
      git('status', '--porcelain'),
      git('ls-files', '--stage'),
      readFileSync(draft, 'utf8'),
    ]
    const before = original()
    assert.equal(current.view().draftChanged, true)
    assert.equal(current.view().status, action === 'approve' ? 'delivered' : 'rejected')
    const copy = minutesCopy(root)
    assert.equal(copy.report.unresolved, 0)
    assert.equal(copy.git('rev-parse', 'main'), project.base)
    assert.equal(
      copy.git('for-each-ref', '--format=%(objectname)', formatRef),
      action === 'approve' ? gate.candidate : '',
    )
    assert.equal(copy.git('cat-file', '-t', gate.candidate), 'commit')
    assert.notEqual(
      spawnSync('git', [...gitOptions, 'cat-file', '-e', later], { cwd: copy.bare, env }).status,
      0,
    )
    assert.deepEqual(original(), before)
    if (action === 'approve') {
      const m = copy.data.minutes
      assert.ok(m?.publication)
      assert.equal(m.publication.attribution, 'Minutes ' + project.run)
      delete m.publication
      const old = histories(inventory(join(copy.target, 'state.sqlite')), copy.data)
      assert.equal(old.unresolved, 1)
      assert.equal(old.list[0]?.refs[formatRef], undefined)
    }
  })

for (const fault of [
  'unpublished',
  'unattributed',
  'missing log',
  'late',
  'changed lifetime',
] as const)
  test('Minutes keeps an approval uncertain without publication evidence: ' + fault, async (t) => {
    const { root, repo, current, start, git, calls } = await fixture(t)
    await current.command(start)
    await current.wait()
    const gate = current.view().gate
    assert.ok(gate)
    const choice = { ...gate, action: 'approve' as const }
    if (fault === 'unpublished' || fault === 'unattributed') {
      writeFileSync(join(root, 'decision.json'), JSON.stringify({ ...choice, at: Date.now() }))
      if (fault === 'unattributed')
        git('update-ref', '--create-reflog', '-m', 'Local draft', formatRef, gate.candidate)
    } else {
      assert.equal((await current.command(choice)).status, 'delivered')
      if (fault === 'missing log') {
        const log = join(repo, '.git', 'logs', formatRef)
        renameSync(log, log + '.held')
      } else {
        const expiresAt = gate.expiresAt + Number(fault === 'changed lifetime')
        writeFileSync(join(root, 'gate.json'), JSON.stringify({ ...gate, expiresAt }))
        writeFileSync(
          join(root, 'decision.json'),
          JSON.stringify({ ...choice, expiresAt, at: fault === 'late' ? expiresAt : Date.now() }),
        )
      }
    }
    const refs = git('show-ref')
    assert.equal(current.view().status, 'uncertain')
    const copy = minutesCopy(root)
    assert.equal(copy.report.unresolved, 1)
    assert.equal(copy.data.minutes?.decision?.candidate, gate.candidate)
    assert.equal(copy.data.minutes?.publication, undefined)
    assert.equal(copy.git('cat-file', '-t', gate.candidate), 'commit')
    assert.equal(copy.git('for-each-ref', formatRef), '')
    assert.equal(git('show-ref'), refs)
    assert.deepEqual(calls, ['minutes', 'inspect'])
  })

for (const format of ['legacy', 'veto'] as const)
  test(
    'Minutes archives a verified ' + format + ' veto even before the failure marker',
    async (t) => {
      const { root, project, current, start, service, git, calls } = await fixture(t, format)
      await current.command(start)
      await current.wait()
      unlinkSync(join(root, 'failed.json'))
      const restarted = service()
      const view = restarted.view()
      assert.equal(view.status, 'failed')
      assert.equal(view.reason, format === 'veto' ? 'TESTS' : undefined)
      await assert.rejects(restarted.command({ ...project, action: 'reconcile' }))
      const copy = minutesCopy(root)
      assert.equal(copy.report.unresolved, 0)
      assert.equal(copy.report.receipts, 2)
      assert.equal(copy.data.minutes?.review?.pass, false)
      assert.equal(copy.data.minutes?.failed, undefined)
      assert.equal(copy.git('for-each-ref', formatRef), '')
      assert.equal(git('for-each-ref', formatRef), '')
      assert.deepEqual(calls, ['minutes', 'inspect'])
      const db = inventory(join(copy.target, 'state.sqlite'))
      const proof = copy.data.receipts.at(-1)
      assert.ok(proof)
      proof.receipt.output = 'REJECT ' + project.base
      assert.equal(histories(db, copy.data).unresolved, 1)
      copy.data.receipts.pop()
      assert.equal(histories(db, copy.data).unresolved, 1)
    },
  )

for (const fault of ['missing', 'sha', 'turn', 'reason', 'intent', 'review'])
  test('Minutes leaves an unverified veto suspended: ' + fault, async (t) => {
    const { root, project, current, start, service, git, calls } = await fixture(t, 'veto')
    await current.command(start)
    await current.wait()
    if (fault !== 'intent') unlinkSync(join(root, 'failed.json'))
    const prefix = join(root, 't3-receipts', project.run + '-inspect')
    const file = prefix + '.receipt'
    const proof = records.shape.receipts.element.parse({
      intent: JSON.parse(readFileSync(prefix + '.intent', 'utf8')),
      receipt: JSON.parse(readFileSync(file, 'utf8')),
    })
    if (fault === 'missing') unlinkSync(file)
    else if (fault === 'intent') unlinkSync(prefix + '.intent')
    else if (fault === 'review') {
      const path = join(root, 'review.json')
      writeFileSync(
        path,
        JSON.stringify({
          turn: { ...proof.receipt.turn, inputSha: project.base },
          pass: false,
          reason: 'TESTS',
        }),
      )
    } else {
      if (fault === 'sha') proof.receipt.output = 'REJECT ' + project.base + ' TESTS'
      if (fault === 'turn') proof.receipt.turn.runId = 'other'
      if (fault === 'reason')
        proof.receipt.output = 'REJECT ' + proof.receipt.turn.inputSha + ' LOGIC'
      writeFileSync(file, JSON.stringify(proof.receipt))
    }
    const view = service().view()
    assert.equal(view.status, 'paused')
    assert.equal(view.reason, undefined)
    assert.equal(view.gate, undefined)
    const copy = minutesCopy(root)
    assert.equal(copy.report.unresolved, 1)
    assert.equal(copy.report.receipts, 1)
    assert.equal(copy.data.minutes?.review?.pass, false)
    assert.equal(copy.git('for-each-ref', formatRef), '')
    assert.equal(git('for-each-ref', formatRef), '')
    assert.deepEqual(calls, ['minutes', 'inspect'])
  })
