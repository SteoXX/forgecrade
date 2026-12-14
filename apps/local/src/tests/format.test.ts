import { test, type TestContext } from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync, unlinkSync } from 'node:fs'
import { FormatCommand, formatBrief, formatRef } from '@forgecrade/contracts'
import { env, gitOptions, type T3PlanPort } from '@forgecrade/runtime'
import { FormatService } from '../format.js'
import { runTests } from '../format-git.js'

const source = `export function formatMinutes(m) {
  return [Math.floor(m/60),m%60].map(n=>String(n).padStart(2,'0')).join(':')
}
`
const spec = `import test from 'node:test'
import assert from 'node:assert/strict'
import {formatMinutes} from './format.mjs'
test('minutes',()=>assert.equal(formatMinutes(65),'01:05'))
`
function fixture(t: TestContext, uncertain = false) {
  const root = mkdtempSync(join(tmpdir(), 'minutes-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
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
          if (role === 'minutes') {
            writeFileSync(join(worktreePath, 'format.mjs'), source)
            writeFileSync(join(worktreePath, 'format.test.mjs'), spec)
          }
          time = Date.now()
          throw new Error('Dropped CLI response')
        }
        if (uncertain && title) throw new Error('Peer unavailable')
        const row = { title, threadId: role, projectId: 'test', latestRunId: role }
        if (args[1] === 'list') return JSON.stringify(title ? [row] : [])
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
              text: role === 'minutes' ? 'DONE' : 'APPROVE ' + sha,
            },
          ],
          error: null,
        })
      },
    }
    sessions.set(dir, port)
    return port
  }
  const service = () =>
    new FormatService(root, new AbortController().signal, peer, () => ({
      exit: 0,
      output: 'synthetic',
      accepted: true,
    }))
  const current = service()
  const project = current.command({ action: 'register' }).project
  assert.ok(project)
  const start = { action: 'start', ...project, ...formatBrief } as const
  return { root, repo, git, calls, current, service, project, start }
}

test('Minutes peer recovers a missing receipt without repeating a turn or commit', async (t) => {
  const { root, git, calls, current, service, project, start, repo } = fixture(t)
  const draft = readFileSync(join(repo, 'format.mjs'))
  current.command(start)
  current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  assert.equal(git('for-each-ref', formatRef), '')
  const commits = git('rev-list', '--all')
  unlinkSync(join(root, 't3-receipts', project.run + '-minutes.receipt'))
  const restarted = service()
  assert.equal(restarted.view().status, 'paused')
  restarted.command({ action: 'reconcile', ...project })
  await restarted.wait()
  assert.deepEqual(restarted.view().gate, gate)
  assert.deepEqual(calls, ['minutes', 'inspect'])
  assert.throws(() => restarted.command({ ...gate, action: 'approve', candidate: project.base }))
  assert.equal(git('for-each-ref', formatRef), '')
  const approve = { ...gate, action: 'approve' } as const
  assert.equal(restarted.command(approve).status, 'delivered')
  assert.equal(service().command(approve).status, 'delivered')
  assert.equal(git('rev-parse', formatRef), gate.candidate)
  assert.equal(git('rev-list', '--all'), commits)
  assert.equal(git('rev-parse', 'HEAD'), project.base)
  assert.deepEqual(readFileSync(join(repo, 'format.mjs')), draft)
  assert.equal(git('remote'), '')
  assert.throws(() => restarted.command({ ...gate, action: 'reject' }))
})

test('Minutes rejects other commands and changes outside the two files', async (t) => {
  const { root, git, current, start, calls } = fixture(t)
  for (const extra of [{ command: 'node --version' }, { request: 'Other' }, { repo: 'different' }])
    assert.equal(FormatCommand.safeParse({ ...start, ...extra }).success, false)
  assert.throws(() => current.command({ ...start, base: '0'.repeat(40) }))
  assert.deepEqual(calls, [])
  current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  writeFileSync(join(root, 'minutes', 'trees', 'minutes', 'notes.txt'), 'draft')
  assert.throws(() => current.command({ ...gate, action: 'approve' }))
  assert.equal(git('for-each-ref', formatRef), '')
})

test('Minutes pauses on uncertain dispatch and never resends', async (t) => {
  const { current, start, calls, service, project } = fixture(t, true)
  current.command(start)
  await current.wait()
  const restarted = service()
  restarted.command({ action: 'reconcile', ...project })
  await restarted.wait()
  assert.equal(restarted.view().status, 'paused')
  assert.deepEqual(calls, ['minutes'])
})

test('Minutes offline runner checks the candidate and suppresses arbitrary output', async (t) => {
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
  const { current, start, repo, project } = fixture(t)
  current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  const result = runTests(repo, gate.candidate)
  assert.equal(result.accepted, true)
  assert.match(result.output, /^# tests 1 · # pass 1 · # fail 0$/)
  assert.equal(runTests(repo, project.base).accepted, false)
})

test('Minutes rejection is final and the checkout remains dirty', async (t) => {
  const { current, start, git } = fixture(t)
  current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  assert.equal(current.command({ ...gate, action: 'reject' }).status, 'rejected')
  assert.throws(() => current.command({ ...gate, action: 'approve' }))
  assert.equal(git('for-each-ref', formatRef), '')
  assert.equal(git('status', '--porcelain'), 'M format.mjs')
})

test('Minutes detects edits within scope after review', async (t) => {
  const { current, start, root, git } = fixture(t)
  current.command(start)
  await current.wait()
  const gate = current.view().gate
  assert.ok(gate)
  writeFileSync(join(root, 'minutes', 'trees', 'minutes', 'format.mjs'), source + '// updated\n')
  assert.throws(() => current.command({ ...gate, action: 'approve' }))
  assert.equal(git('for-each-ref', formatRef), '')
})
