import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { test } from 'node:test'
import { IntakeRun, workFiles, workRef } from '@forgecrade/contracts'
import { LocalProjects } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { Projects } from '../projects.js'
import { Workflows } from '../workflow.js'
import { namespacesAvailable } from './project-fixture.js'
import { WorkGit, catalogBase, catalogTree, checkSource } from '../work-git.js'
import { generate, git, goal, seed } from './catalog.js'

test('pinned catalog is opt-in and a real merge conflict retains both attempts', async (t) => {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-library-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const { base, tree, repo, intact } = seed(join(root, 'original'))
  assert.equal(base, catalogBase)
  assert.equal(tree, catalogTree)
  const run = IntakeRun.parse({
    id: randomUUID(),
    sha: base,
    branch: 'main',
    profile: 'test',
    request: goal.request,
    criteria: goal.criterion,
    question: '',
    priority: 'normal',
    seconds: 15,
    configuration: 1,
    at: 1,
    answers: [],
    pending: '',
    status: 'ready',
  })
  const catalog = { source: repo, generate }
  await assert.rejects(checkSource(repo, run))
  await assert.rejects(checkSource(repo, run, { ...catalog, source: root }))
  const work = new WorkGit(join(root, 'private'), repo, run, catalog)
  await work.init()
  const write = async (task: 'trim' | 'upper', method: string) => {
    const a = { id: randomUUID(), task, number: 1, parents: [base], input: base }
    const path = await work.checkout(a)
    const file = join(path, 'index.mjs')
    const data = 'export function format(value) { return value.' + method + '() }\n'
    writeFileSync(file, data)
    const commit = await work.record(path, a)
    return { path, a, file, commit, data }
  }
  // Separate from the normal DAG, whose validator forbids concurrent overlapping writes.
  const first = await write('trim', 'trim')
  const second = await write('upper', 'toUpperCase')
  const parents = [first.commit, second.commit]
  assert.throws(
    () => git(work.repo, 'merge-tree', '--write-tree', ...parents),
    (error: unknown) =>
      error instanceof Error &&
      'status' in error &&
      error.status === 1 &&
      'stdout' in error &&
      String(error.stdout).includes('CONFLICT (content)'),
  )
  await assert.rejects(work.combine(parents), /Unconfirmed Git operation/)
  for (const { path, a, file, commit, data } of [first, second]) {
    assert.equal(git(work.repo, 'rev-parse', 'refs/forgecrade/attempts/' + a.id), commit)
    assert.equal(readFileSync(file, 'utf8'), data)
    await work.inspect(path, a, commit)
  }
  for (const target of [repo, work.repo]) {
    assert.equal(git(target, 'rev-parse', 'main'), base)
    assert.equal(git(target, 'for-each-ref', 'refs/forgecrade/private'), '')
  }
  intact()
  writeFileSync(join(first.path, 'library', '0.json'), '[]')
  await assert.rejects(work.inspect(first.path, first.a, first.commit))
})

// A temporary, offline restore with one loose object still awaiting transfer.
function pendingObject(root: string, repo: string, revision: string) {
  const id = git(repo, 'rev-parse', revision)
  assert.match(id, /^[a-f0-9]{40}$/)
  const file = join(repo, '.git', 'objects', id.slice(0, 2), id.slice(2))
  const pending = join(root, 'pending-' + id)
  renameSync(file, pending)
  return () => renameSync(pending, file)
}

for (const stage of ['before publication', 'before acknowledgement']) {
  test(
    'incomplete catalog copy ' + stage + ' stays on hold without a second publication',
    async (t) => {
      if (!namespacesAvailable()) return t.skip('Requires Bubblewrap')
      const root = mkdtempSync(join(tmpdir(), 'forgecrade-catalog-restore-'))
      const { repo, base, intact } = seed(join(root, 'Library'))
      const local = new LocalProjects(root, root)
      const store = new Store(join(root, 'state.sqlite'))
      const catalog = { source: repo, generate }
      const open = () => {
        const signal = new AbortController().signal
        const flows = new Workflows(
          store.projects,
          local,
          signal,
          false,
          undefined,
          undefined,
          catalog,
        )
        return new Projects(store.projects, local, signal, false, undefined, flows)
      }
      const service = open()
      t.after(async () => {
        await service.wait()
        store.close()
        rmSync(root, { recursive: true, force: true })
      })
      const { id: project } = await service.register({
        key: randomUUID(),
        name: 'Library',
        root: local.scope,
      })
      const state = () => store.projects.read(local.scope, project).state
      const scope = () => ({ project, key: randomUUID(), version: state().version })
      const run = randomUUID()
      await service.command(project, { ...scope(), action: 'configure', profile: 'test' })
      await service.command(project, {
        ...scope(),
        key: run,
        action: 'start',
        branch: 'main',
        sha: base,
        profile: 'test',
        request: goal.request,
        criteria: goal.criterion,
        priority: 'normal',
        seconds: 15,
        question: '',
      })
      const selection = { input: goal.input, expected: goal.expected }
      const ready = await service.command(project, {
        ...scope(),
        action: 'compose',
        run,
        sha: base,
        selection: { ...selection, operations: ['trim', 'upper'], files: [...workFiles] },
      })
      const plan = ready.runs[0]?.proposal
      assert.ok(plan)
      await service.command(project, {
        ...scope(),
        action: 'launch',
        run,
        sha: base,
        mode: 'local',
        plan,
      })
      await service.wait()
      const flow = () => state().runs[0]?.workflow
      const request = state().runs[0]
      const gate = flow()?.gate
      assert.ok(gate && request)
      const attempts = flow()?.attempts
      assert.equal(attempts?.length, 5)
      const dest = workRef(run)
      const ref = () => git(repo, 'for-each-ref', '--format=%(objectname)', dest)
      const before = stage === 'before publication'
      let restore: (() => void) | undefined
      const publish = WorkGit.prototype.publish
      const spy = t.mock.method(
        WorkGit.prototype,
        'publish',
        async function (this: WorkGit, ...args: Parameters<typeof publish>) {
          if (before) restore = pendingObject(root, repo, base + ':library/42.json')
          await publish.apply(this, args)
          throw new Error('Controlled loss of acknowledgement')
        },
      )
      const decision = { ...scope(), action: 'decide', run, choice: 'approve', gate } as const
      await service.command(project, decision)
      await service.wait()
      assert.equal(flow()?.status, 'paused')
      assert.equal(flow()?.pendingDelivery, true)
      assert.equal(ref(), before ? '' : gate.candidate)
      const work = new WorkGit(join(root, 'workflows', run), repo, request, catalog)
      if (before) {
        await assert.rejects(checkSource(repo, request, catalog))
      } else {
        // This tree belongs only to an intermediate commit. The final two files
        // and the baseline are still available, so checking the tip alone is insufficient.
        restore = pendingObject(root, repo, gate.candidate + '^1^{tree}')
        await checkSource(repo, request, catalog)
        await assert.rejects(work.confirm(gate.candidate, gate.id))
      }
      const next = open()
      next.recover()
      await next.read(project)
      assert.equal(flow()?.status, 'paused')
      assert.equal(flow()?.pendingDelivery, true)
      assert.deepEqual(flow()?.attempts, attempts)
      assert.ok(restore)
      restore()
      await checkSource(repo, request, catalog)
      if (!before) {
        const complete = pendingObject(root, repo, base + ':library/73.json')
        await assert.rejects(work.confirm(gate.candidate, gate.id))
        complete()
      }
      await Promise.all([next.read(project), next.read(project)])
      await next.command(project, decision)
      await next.wait()
      assert.equal(spy.mock.callCount(), 1)
      assert.equal(flow()?.status, before ? 'paused' : 'delivered')
      assert.deepEqual(flow()?.attempts, attempts)
      assert.equal(ref(), before ? '' : gate.candidate)
      if (!before) assert.equal(git(repo, 'reflog', 'show', '--format=%H', dest), gate.candidate)
      assert.equal(git(work.repo, 'rev-parse', gate.candidate), gate.candidate)
      assert.equal(
        git(work.repo, 'worktree', 'list', '--porcelain').split('worktree ').length - 1,
        6,
      )
      intact()
    },
  )
}
