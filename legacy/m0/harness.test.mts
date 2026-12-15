import assert from 'node:assert/strict'
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test, type TestContext } from 'node:test'
import { requireCompleted, verifyFailedWorktree } from './t3-thread.mjs'

test('completed requires an explicit zero pending count before progressing', () => {
  const state = { status: 'completed', runCount: 1, error: null }
  requireCompleted({ ...state, pendingRequestCount: 0 })
  for (const count of [1, -1, null, undefined, '0', false]) {
    assert.throws(() => requireCompleted({ ...state, pendingRequestCount: count }), /Leave paused/)
  }
})

function fixture(t: TestContext) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'forgecrade-harness-')))
  t.after(() => rmSync(root, { recursive: true }))
  const worktreePath = join(root, 'state/worktrees/ext-repo/factory-m0-fault-a12')
  mkdirSync(worktreePath, { recursive: true })
  const base = '1'.repeat(40)
  const thread = {
    title: 'm0-fault',
    status: 'failed',
    pendingRequestCount: 0,
    runCount: 1,
    branch: 'factory/m0/fault',
    worktreePath,
  }
  const commands = new Map<string, string>([
    ['rev-parse --show-toplevel', worktreePath],
    ['rev-parse --path-format=absolute --git-common-dir', join(root, 'ext-repo/.git')],
    ['branch --show-current', thread.branch],
    ['rev-parse HEAD', base],
    ['status --porcelain --untracked-files=all --ignored', ''],
  ])
  const git = (cwd: string, ...args: string[]) => {
    assert.equal(cwd, worktreePath)
    const result = commands.get(args.join(' '))
    if (result === undefined) throw new Error('Git command failed')
    return result
  }
  const verify = (peerCwd = worktreePath) =>
    verifyFailedWorktree({ thread }, peerCwd, base, root, git)
  return { verify, thread, commands, worktreePath }
}

test('failed worktree must exist and match both the peer and T3', (t) => {
  const { verify, thread, worktreePath } = fixture(t)
  verify()
  assert.throws(() => verify(worktreePath + 'b'), /Invalid failed thread/)
  thread.worktreePath = worktreePath + 'c'
  assert.throws(() => verify(thread.worktreePath), { code: 'ENOENT' })
})

test('the failure check requires one failed run with no pending request', (t) => {
  const { thread, verify } = fixture(t)
  for (const changes of [{ status: 'completed' }, { runCount: 2 }, { pendingRequestCount: 1 }]) {
    const original = { ...thread }
    Object.assign(thread, changes)
    assert.throws(() => verify(), /Invalid failed thread/)
    Object.assign(thread, original)
  }
})

test('failed worktree rejects a wrong SHA, branch, repository, dirty state or artifact', (t) => {
  const { verify, commands, worktreePath } = fixture(t)
  for (const [command, result] of commands) {
    commands.set(command, 'unexpected')
    assert.throws(() => verify(), /Unexpected Git state/, command)
    commands.set(command, result)
  }
  writeFileSync(join(worktreePath, 'evidence.txt'), 'synthetic')
  assert.throws(() => verify(), /Unexpected Git state/)
})

test('every failed Git check aborts verification, including an unavailable status', (t) => {
  const { verify, commands } = fixture(t)
  for (const [command, result] of [...commands]) {
    commands.delete(command)
    assert.throws(() => verify(), /Git command failed/, command)
    commands.set(command, result)
  }
})
