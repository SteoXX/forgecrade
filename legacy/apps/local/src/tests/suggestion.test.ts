import { DatabaseSync } from 'node:sqlite'
import { setTimeout as delay } from 'node:timers/promises'
import { WorkGit } from '../work-git.js'
import { test, type TestContext } from 'node:test'
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, rmSync, existsSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { IntakeCommand, SuggestionResult, parseSuggestion, workFiles } from '@forgecrade/contracts'
import { projectState, selectionIssue, plannerContext, suggestionDigest } from '@forgecrade/domain'
import { LocalProjects } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Projects } from '../projects.js'
import { peerSuggestion, type PeerSuggestion } from '../suggestion.js'
import { textRepository, namespacesAvailable } from './project-fixture.js'

const request =
  'Per le etichette della biblioteca togli gli spazi esterni e converti il testo in minuscolo.'
const criteria = '"  LuNa  BLU " → "luna  blu"'
async function setup(
  t: TestContext,
  text = request,
  criterion = criteria,
  peer: PeerSuggestion = peerSuggestion,
  clock = Date.now,
) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-suggest-'))
  const sample = textRepository(root, 'Books')
  const store = new Store(join(root, 'state.sqlite'), clock)
  const git = new LocalProjects(root, root)
  const controller = new AbortController()
  const signal = controller.signal
  const calls: string[] = []
  const service: Projects = new Projects(store.projects, git, signal, false, (value, signal) => {
    const p = current()?.planning
    assert.equal(current()?.status, 'planning')
    assert.equal(p?.turns, 1)
    assert.ok(p?.token && p.role === 'suggest')
    calls.push(value)
    return peer(value, signal)
  })
  t.after(async () => {
    await service.wait()
    store.close()
    rmSync(root, { recursive: true, force: true })
  })
  const { id: project } = await service.register({
    key: randomUUID(),
    root: git.scope,
    name: 'Books',
  })
  const record = () => store.projects.read(git.scope, project)
  const current = () => record().state.runs[0]
  const scope = () => ({ project, version: record().state.version, key: randomUUID() })
  await service.command(project, { ...scope(), action: 'configure', profile: 'test' })
  const run = randomUUID(),
    sha = sample.sha
  await service.command(project, {
    ...scope(),
    key: run,
    action: 'start',
    profile: 'test',
    request: text,
    criteria: criterion,
    branch: 'main',
    sha,
    priority: 'normal',
    seconds: 5,
    question: '',
  })
  const ask = { ...scope(), action: 'suggest', mode: 'local', run, sha, files: workFiles } as const
  const cmd = IntakeCommand.parse(ask)
  return {
    controller,
    service,
    store,
    signal,
    git,
    project,
    scope,
    record,
    current,
    cmd,
    run,
    sha,
    calls,
    sample,
  }
}

test('one planner reservation, exact preview and digest survive restart before explicit launch', async (t) => {
  const {
    service,
    store,
    signal,
    git,
    project,
    scope,
    record,
    current,
    cmd,
    run,
    sha,
    calls,
    sample,
  } = await setup(t)
  const initial = sample.snapshot()
  await service.command(project, cmd)
  await service.wait()
  const ready = current()
  assert.ok(ready?.selection && ready.planning?.digest && ready.proposal)
  assert.deepEqual(ready.selection.operations, ['trim', 'lower'])
  assert.equal(ready.workflow, undefined)
  assert.equal(calls.length, 1)
  assert.ok(!calls[0]?.includes('LuNa') && !calls[0]?.includes(sha))
  const next = new Projects(store.projects, git, signal)
  next.recover()
  const restored = (await next.read(project)).runs[0]
  assert.deepEqual(restored, ready)
  await next.command(project, cmd)
  assert.equal(calls.length, 1)
  const confirmation = {
    attempt: ready.planning.id,
    digest: ready.planning.digest,
    selection: ready.selection,
  }
  const launch = {
    ...scope(),
    action: 'launch',
    mode: 'local',
    run,
    sha,
    plan: ready.proposal,
  } as const
  await assert.rejects(next.command(project, launch))
  for (const wrong of [
    { ...confirmation, attempt: randomUUID() },
    { ...confirmation, digest: 'd'.repeat(64) },
    { ...confirmation, selection: { ...ready.selection, expected: 'Luna' } },
  ])
    await assert.rejects(next.command(project, { ...launch, confirmation: wrong }))
  await assert.rejects(
    next.command(project, { ...launch, confirmation, plan: { ...ready.proposal, seconds: 10 } }),
  )
  const { events, entry } = record()
  for (const event of events) {
    const data = event.data
    if (data.action === 'suggested' && 'plan' in data.result) {
      assert.equal(IntakeCommand.safeParse(data).success, false)
      data.result.digest = 'e'.repeat(64)
    }
  }
  assert.throws(() => projectState({ ...entry, root: git.scope }, events))
  assert.throws(() => projectState({ ...entry, root: 'a'.repeat(64) }, record().events))
  assert.deepEqual(sample.snapshot(), initial)
  const backup = store.backup()
  try {
    backup.restore()
  } finally {
    backup.dispose()
  }
  if (namespacesAvailable()) {
    const inspect = WorkGit.prototype.inspect
    let qaInspections = 0
    t.mock.method(
      WorkGit.prototype,
      'inspect',
      async function (this: WorkGit, ...args: Parameters<typeof inspect>) {
        if (args[1].task === 'qa' && ++qaInspections === 2) await delay(200)
        return inspect.apply(this, args)
      },
    )
    await next.command(project, { ...launch, confirmation })
    await next.wait()
    assert.equal(current()?.workflow?.status, 'gate')
    const qa = current()?.workflow?.attempts.find((a) => a.task === 'qa')
    assert.ok(qa?.finishedAt && qa.outcome?.durationMs !== undefined)
    assert.ok(qa.finishedAt - qa.startedAt - qa.outcome.durationMs >= 180)
    assert.ok(qaInspections >= 2)
  }
})
for (const [text, criterion, issue] of [
  ['Togli gli spazi esterni e le lettere.', '"  Luna  Blu " → "Luna  Blu"', 'unclear'],
  ['Compatta solo gli spazi interni.', '"  Luna  Blu " → "Luna Blu"', 'unclear'],
  ['Compatta gli spazi.', '"  Luna  Blu " → "Luna Blu"', 'unclear'],
  [
    'Togli solo gli spazi esterni e compatta quelli interni.',
    '"  Luna  Blu " → "Luna Blu"',
    'unclear',
  ],
  ['Converti il testo in minuscolo e togli gli spazi esterni.', criteria, 'unclear'],
  ['Sistema il testo.', criteria, 'unclear'],
  ['Ordina i titoli per anno.', criteria, 'scope'],
  [request, '"  LuNa  BLU " → "LUNA BLU"', 'example'],
  ['Converti il testo in maiuscolo e minuscolo.', criteria, 'unclear'],
] as const)
  test('no planner call and no worker for ' + text, async (t) => {
    const { service, project, cmd, calls, current } = await setup(t, text, criterion)
    await service.command(project, cmd)
    await service.wait()
    assert.equal(current()?.planning?.issue, issue)
    assert.equal(current()?.status, 'needs_input')
    assert.equal(current()?.workflow, undefined)
    assert.equal(calls.length, 0)
  })
for (const output of [
  '{"ops":["upper"],"files":"index"}',
  '{"ops":["lower"],"files":"other"}',
  '{"issue":"unclear"}',
  '{"ops":["trim","lower"],"files":"index","approve":true}',
])
  test('closed planner output ' + output, async (t) => {
    const { service, project, cmd, calls, current, scope } = await setup(
      t,
      request,
      criteria,
      () => output,
    )
    await service.command(project, cmd)
    await service.wait()
    assert.equal(current()?.status, 'needs_input')
    assert.equal(current()?.proposal, undefined)
    await service.command(project, cmd)
    await assert.rejects(service.command(project, { ...cmd, ...scope() }))
    assert.equal(calls.length, 1)
  })
test('unconfirmed planning is terminal on restart, including replay of the same key', async (t) => {
  const { service, store, git, project, cmd, current, scope, calls } = await setup(t)
  store.projects.command(git.scope, cmd, () => {})
  await assert.rejects(service.command(project, { ...scope(), action: 'reset' }))
  service.recover()
  service.recover()
  await service.command(project, cmd)
  await assert.rejects(service.command(project, { ...cmd, ...scope() }))
  assert.equal(current()?.planning?.issue, 'unconfirmed')
  assert.equal(current()?.proposal, undefined)
  assert.deepEqual(calls, [])
})
test('trim accepts whitespace-only examples and the planner codec rejects duplicate fields', () => {
  assert.equal(
    selectionIssue({ operations: ['trim'], files: [...workFiles], input: '   ', expected: '' }),
    undefined,
  )
  assert.throws(() => parseSuggestion('{"ops":["trim"],"ops":["lower"],"files":"index"}'))
})
test('a later local commit withdraws preview and prevents authorization', async (t) => {
  const { sample, project, service, scope, current, cmd, run, sha } = await setup(t)
  await assert.rejects(service.command(project, IntakeCommand.parse({ ...cmd, mode: 't3' })))
  assert.equal(current()?.planning, undefined)
  await service.command(project, cmd)
  await service.wait()
  const ready = current()
  assert.ok(ready?.selection && ready.planning?.digest && ready.proposal)
  sample.git(
    '-c',
    'user.name=Fixture',
    '-c',
    'user.email=fixture@example.invalid',
    'commit',
    '--allow-empty',
    '-qm',
    'New edition',
  )
  assert.equal((await service.read(project)).runs[0]?.previewBlocked, true)
  await assert.rejects(
    service.command(project, {
      ...scope(),
      action: 'launch',
      run,
      sha,
      plan: ready.proposal,
      mode: 'local',
      confirmation: {
        attempt: ready.planning.id,
        digest: ready.planning.digest,
        selection: ready.selection,
      },
    }),
  )
  assert.equal(current()?.workflow, undefined)
})
test('prior whitespace clarification still replays and trim can now return the empty string', async (t) => {
  const { service, scope, cmd, project, run, sha, record } = await setup(
    t,
    'Togli gli spazi esterni.',
    '"   " -> ""',
  )
  const { events, entry } = record()
  const selection = {
    input: '   ',
    expected: '',
    operations: ['trim'] as ['trim'],
    files: [...workFiles],
  }
  const event = {
    version: 4,
    at: Date.now(),
    data: {
      ...scope(),
      action: 'compose' as const,
      run,
      sha,
      selection,
      resolution: { planner: 2, validator: 2, issue: 'example' } as const,
    },
  }
  assert.equal(projectState(entry, [...events, event]).runs[0]?.status, 'needs_input')
  await service.command(project, cmd)
  await service.wait()
  assert.deepEqual(record().state.runs[0]?.selection, selection)
})

test('explicit outer and inner clauses compose in order with a case change', async (t) => {
  const { service, project, cmd, calls, current } = await setup(
    t,
    'Elimina gli spazi iniziali e finali e comprimi gli spazi interni poi converti il testo in maiuscolo.',
    '"  Luna  Blu " → "LUNA BLU"',
  )
  await service.command(project, cmd)
  await service.wait()
  assert.deepEqual(current()?.selection?.operations, ['spaces', 'upper'])
  assert.equal(calls.length, 1)
})

test('replay applies the recorded grammar even when a legacy partial match would now be refused', async (t) => {
  const { service, project, cmd, record, git } = await setup(
    t,
    'Togli gli spazi esterni.',
    '" Luna " → "Luna"',
  )
  await service.command(project, cmd)
  await service.wait()
  for (const version of [1, 2] as const) {
    const { events, entry } = record()
    const scope = { ...entry, root: git.scope }
    const start = events[1]?.data,
      ask = events[2]?.data,
      end = events[3]?.data
    assert.ok(
      start?.action === 'start' &&
        ask?.action === 'suggest' &&
        end?.action === 'suggested' &&
        'plan' in end.result,
    )
    assert.ok('reservation' in ask)
    assert.equal(ask.reservation.version, 2)
    start.request = 'Togli gli spazi esterni e le lettere.'
    const ready = projectState(scope, events.slice(0, 2)).runs[0]
    assert.ok(ready)
    ask.reservation.version = version
    ask.reservation.context = plannerContext(scope, ready, ask, version)
    end.context = ask.reservation.context
    const p = projectState(scope, events.slice(0, 3)).runs[0]?.planning
    assert.ok(p)
    end.result.digest = suggestionDigest(p, end.result.plan)
    if (version === 1) {
      delete end.verifiedAt
      assert.equal(projectState(scope, events).runs[0]?.planning?.digest, end.result.digest)
    } else assert.throws(() => projectState(scope, events))
  }
})

for (const kind of ['short', 'long', 'restart'] as const)
  test('planner persists one verified receipt under SQLite contention: ' + kind, async (t) => {
    let now = Date.now()
    let writer: DatabaseSync
    const { store, service, project, cmd, current, calls, record, controller, git } = await setup(
      t,
      request,
      criteria,
      (text) => {
        writer.exec('BEGIN IMMEDIATE')
        return peerSuggestion(text)
      },
      () => now,
    )
    writer = new DatabaseSync(store.projects.databasePath)
    let final = service
    let receipt: SuggestionResult
    let file: string
    try {
      await service.command(project, cmd)
      file = store.projects.databasePath + '.suggest-' + current()?.planning?.id + '.json'
      for (let i = 0; !existsSync(file) && i < 300; i++) await delay(10)
      receipt = SuggestionResult.parse(JSON.parse(readFileSync(file, 'utf8')))
      assert.equal(receipt.verifiedAt, now)
      assert.equal(current()?.status, 'planning')
      if (kind === 'long') await delay(1350)
      if (kind !== 'short') now += 180001
      if (kind === 'restart') {
        controller.abort()
        await service.wait()
        final = new Projects(store.projects, git, new AbortController().signal)
        final.recover()
        final.recover()
      }
      const views = await Promise.all([
        final.read(project),
        final.command(project, cmd),
        final.read(project),
      ])
      for (const view of views) assert.equal(view.runs[0]?.plannerPersisting, true)
      assert.deepEqual(JSON.parse(readFileSync(file, 'utf8')), receipt)
    } finally {
      writer.close()
    }
    await final.wait()
    assert.ok('digest' in receipt.result)
    assert.equal(current()?.planning?.digest, receipt.result.digest)
    assert.equal(current()?.status, 'ready')
    assert.equal(existsSync(file), false)
    // Process loss just after COMMIT can leave an identical receipt next to the journal.
    writeFileSync(file, JSON.stringify(receipt))
    final.recover()
    assert.equal(existsSync(file), false)
    assert.throws(() =>
      store.projects.suggested(git.scope, { ...receipt, result: { issue: 'unconfirmed' } }),
    )
    assert.equal(record().events.filter((e) => e.data.action === 'suggested').length, 1)
    assert.equal(calls.length, 1)
    assert.equal(current()?.workflow, undefined)
    const backup = store.backup()
    try {
      backup.restore()
    } finally {
      backup.dispose()
    }
  })

test('observation closes an expired intent once, even without restarting the server', async (t) => {
  let now = Date.now()
  const { store, service, git, project, cmd, current, record, calls } = await setup(
    t,
    request,
    criteria,
    peerSuggestion,
    () => now,
  )
  store.projects.command(git.scope, cmd, () => {})
  now += 179999
  assert.equal((await service.read(project)).runs[0]?.status, 'planning')
  now++
  for (const view of await Promise.all([
    service.read(project),
    service.read(project),
    service.command(project, cmd),
  ])) {
    assert.equal(view.runs[0]?.status, 'needs_input')
    assert.equal(view.runs[0]?.planning?.issue, 'unconfirmed')
  }
  assert.equal(current()?.workflow, undefined)
  assert.equal(record().events.filter((e) => e.data.action === 'suggested').length, 1)
  assert.equal(calls.length, 0)
})

test('recovery requires the same intent and verification strictly before expiry', async (t) => {
  const { store, service, project, cmd, current, record, calls, git } = await setup(t)
  await service.command(project, cmd)
  await service.wait()
  const p = current()?.planning
  const { entry, events } = record()
  const last = events.at(-1)
  assert.ok(p && last?.data.action === 'suggested')
  const file = store.projects.databasePath + '.suggest-' + p.id + '.json'
  writeFileSync(file, JSON.stringify({ ...last.data, context: '0'.repeat(64) }))
  assert.throws(() => service.recover(), /receipt mismatch/)
  assert.equal(existsSync(file), true)
  assert.equal(calls.length, 1)
  last.at = p.expiresAt + 1
  for (const time of [undefined, p.startedAt - 1, p.expiresAt, last.at + 1]) {
    last.data.verifiedAt = time
    assert.throws(() => projectState({ ...entry, root: git.scope }, events))
  }
  last.data.verifiedAt = p.expiresAt - 1
  assert.equal(
    projectState({ ...entry, root: git.scope }, events).runs[0]?.planning?.digest,
    p.digest,
  )
})

for (const [code, issue] of [
  ['rate_limit_exceeded', 'rate_limit'],
  ['usage_limit_reached', 'quota'],
  ['authentication_required', 'auth'],
  ['timeout', 'timeout'],
  ['model_not_found', 'provider'],
  ['unknown', 'unconfirmed'],
] as const)
  test('one terminal provider report without fallback: ' + code, async (t) => {
    const { checkProvider } = await import('@forgecrade/runtime')
    const { project, service, git, store, cmd, current, calls, record } = await setup(
      t,
      request,
      criteria,
      () => {
        checkProvider({ code, message: 'unstructured diagnostic' })
        throw new Error('Unconfirmed')
      },
    )
    await service.command(project, cmd)
    await service.wait()
    const reopened = new Projects(store.projects, git, new AbortController().signal)
    reopened.recover()
    await reopened.command(project, cmd)
    assert.equal(current()?.planning?.issue, issue)
    assert.equal(current()?.status, 'needs_input')
    assert.equal(current()?.workflow, undefined)
    assert.equal(calls.length, 1)
    assert.equal(JSON.stringify(record()).includes('unstructured diagnostic'), false)
  })

test('planner cancellation is intent-specific, durable and fences a late completion', async (t) => {
  const { service, project, cmd, calls, current, run, scope, record } = await setup(
    t,
    request,
    criteria,
    async (text, signal) => {
      await delay(2000, undefined, { signal }).catch(() => {})
      return peerSuggestion(text)
    },
  )
  await service.command(project, cmd)
  for (let i = 0; i < 200 && !calls.length; i++) await delay(5)
  const attempt = current()?.planning?.id
  assert.ok(attempt)
  const cancel = { ...scope(), action: 'cancelPlanner', attempt, run } as const
  await assert.rejects(service.command(project, { ...cancel, attempt: randomUUID() }))
  await service.command(project, cancel)
  await service.wait()
  await service.command(project, cancel)
  await service.command(project, cmd)
  assert.equal(calls.length, 1)
  assert.equal(current()?.planning?.issue, 'cancelled')
  assert.equal(current()?.proposal, undefined)
  assert.equal(record().events.filter((e) => e.data.action === 'cancelPlanner').length, 1)
})
