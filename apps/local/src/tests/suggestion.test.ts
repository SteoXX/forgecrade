import { setTimeout as delay } from 'node:timers/promises'
import { WorkGit } from '../work-git.js'
import { test, type TestContext } from 'node:test'
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { IntakeCommand, parseSuggestion, workFiles } from '@forgecrade/contracts'
import { projectState, selectionIssue } from '@forgecrade/domain'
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
) {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-suggest-'))
  const sample = textRepository(root, 'Books')
  const store = new Store(join(root, 'state.sqlite'))
  const git = new LocalProjects(root, root)
  const signal = new AbortController().signal
  const calls: string[] = []
  const service: Projects = new Projects(store.projects, git, signal, false, (value) => {
    const p = current()?.planning
    assert.equal(current()?.status, 'planning')
    assert.equal(p?.turns, 1)
    assert.ok(p?.token && p.role === 'suggest')
    calls.push(value)
    return peer(value)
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
