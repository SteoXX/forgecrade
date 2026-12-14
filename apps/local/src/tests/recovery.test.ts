import { test } from 'node:test'
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync, unlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { checkStage, retireCheck, T3Turns, ProviderStop } from '@forgecrade/runtime'

test('cleanup only retires intact registered scratch after process exit', (t) => {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-stage-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const inputs = [
    { name: 'index.mjs', bytes: '// module' },
    { name: 'index.test.mjs', bytes: '// test' },
  ]
  const slot = { root, id: randomUUID() }
  const active = checkStage(slot, inputs)
  retireCheck(slot)
  assert.ok(existsSync(active.stage))
  active.dispose()
  assert.ok(!existsSync(active.stage))
  const stage = () => {
    const abandoned = { root, id: randomUUID() }
    const script =
      "import {checkStage} from '@forgecrade/runtime'; checkStage(JSON.parse(process.argv[1]),JSON.parse(process.argv[2]))"
    execFileSync(
      process.execPath,
      ['--input-type=module', '-e', script, JSON.stringify(abandoned), JSON.stringify(inputs)],
      { cwd: new URL('../../', import.meta.url), env: { PATH: '/usr/bin:/bin' } },
    )
    return { ...abandoned, path: join(root, 'checks', abandoned.id) }
  }
  const clean = stage(),
    changed = stage(),
    extra = stage(),
    unmarked = stage()
  unlinkSync(join(changed.path, 'index.mjs'))
  writeFileSync(join(changed.path, 'index.mjs'), '// replaced', { flag: 'wx', mode: 0o400 })
  writeFileSync(join(extra.path, 'note.txt'), 'keep')
  unlinkSync(unmarked.path + '.json')
  for (const item of [clean, changed, extra, unmarked]) retireCheck(item)
  assert.ok(!existsSync(clean.path))
  for (const item of [changed, extra, unmarked]) assert.ok(existsSync(join(item.path, 'index.mjs')))
  assert.equal(readFileSync(join(extra.path, 'note.txt'), 'utf8'), 'keep')
})

test('an original provider turn fences a second dispatch when local acknowledgement is missing', async (t) => {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-observe-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const intent = {
    version: 1,
    key: randomUUID() + '-suggest',
    sha: 'a'.repeat(40),
    model: 'gpt-6-luna',
    dispatchVersion: 2,
  } as const
  const row = {
    title: 'forgecrade ' + intent.key + ' ' + intent.sha,
    projectId: 'example',
    threadId: 'thread',
    latestRunId: 'run',
  }
  const signal = new AbortController().signal
  let starts = 0
  const observer = () =>
    new T3Turns(
      root,
      {
        worktrees: root,
        interval: () => ({ startedAt: 1, completedAt: 2 }),
        async cli(args, _signal, authorize) {
          if (args[1] === 'start') {
            authorize?.()
            starts++
            throw new Error('Dropped confirmation')
          }
          if (args[1] === 'list') return JSON.stringify(starts ? [row] : [])
          return JSON.stringify({
            thread: {
              ...row,
              branch: null,
              worktreePath: null,
              status: 'failed',
              providerInstanceId: 'codex',
              model: intent.model,
              runCount: 1,
              pendingRequestCount: 0,
            },
            messages: [],
            error: { code: 'usage_limit_reached' },
          })
        },
      },
      signal,
      () => {},
    )
  const lease = () => ({ token: 1, expiresAt: Date.now() + 5000 })
  const signals: string[] = []
  for (const recovery of [false, true])
    await assert.rejects(
      observer().result(intent, 'Synthetic example', signal, recovery, lease, (error) =>
        signals.push(error.reason),
      ),
      (e) => e instanceof ProviderStop && e.reason === 'quota',
    )
  assert.deepEqual(signals, ['quota', 'quota'])
  unlinkSync(join(root, 't3-receipts', intent.key + '.intent'))
  await assert.rejects(observer().result(intent, 'Synthetic example', signal, true, lease))
  assert.equal(starts, 1)
})
