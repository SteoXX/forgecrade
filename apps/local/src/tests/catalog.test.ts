import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { test } from 'node:test'
import { IntakeRun } from '@forgecrade/contracts'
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
