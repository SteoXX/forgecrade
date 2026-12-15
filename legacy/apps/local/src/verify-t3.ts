// Only invoked by the isolated smoke harness, after the sandbox exits.
// Replay public CLI responses without running a provider or connecting to a server.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { Run, fixtureProject, fixtureRun } from '@forgecrade/contracts'
import { ThreadReader } from '@forgecrade/runtime'
import { z } from 'zod'

const baseline = z.object({
  base: z.string(),
  projectId: z.string().min(1),
  threadId: z.string(),
  runId: z.string(),
  worktree: z.string().startsWith('/fixture/state/worktrees/repo/'),
})
function verify(directory: string) {
  const read = (name: string) => readFileSync(join(directory, name), 'utf8')
  const json = (name: string): unknown => JSON.parse(read(name))
  const before = baseline.parse(json('before.json'))
  const run = Run.parse({
    projectId: fixtureProject,
    runId: fixtureRun,
    baseSha: before.base,
    task: 'export-orders',
    status: 'running',
    version: 2,
    binding: null,
    approval: null,
  })
  const profile = {
    version: read('version'),
    listHelp: read('list-help'),
    showHelp: read('show-help'),
  }
  for (const phase of ['before', 'after']) {
    // M0 verified this checkout's Git HEAD and identity inside the namespace.
    const reference = baseline.parse(json(phase + '.json'))
    assert.deepEqual(reference, before)
    const reader = new ThreadReader({
      probe: () => profile,
      list: () => json(phase + '-list.json'),
      show: (id) => (id === before.threadId ? json(phase + '-show.json') : null),
      worktreeHead: (path) => (path === reference.worktree ? reference.base : null),
    })
    const seen = reader.inspect(run, {
      title: 'forgecrade M0 ' + before.base,
      projectId: before.projectId,
      branch: 'factory/m0/task',
      worktree: before.worktree,
    })
    assert.deepEqual(seen, {
      kind: 'observed',
      status: 'completed',
      binding: { threadId: before.threadId, runtimeRunId: before.runId },
    })
  }
}
try {
  const directory = process.argv[2]
  if (!directory) throw new Error()
  verify(directory)
  console.log('M1 reader verified against T3 public CLI before and after restart')
} catch {
  console.error('Public thread contract did not match the verified fixture')
  process.exitCode = 1
}
