import { createHash } from 'node:crypto'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { z } from 'zod'
import { Run } from '@forgecrade/contracts'
import { identity, type Reader } from './reader.js'

export type Scenario =
  'completed' | 'running' | 'failed' | 'cancelled' | 'receipt-lost' | 'interrupted' | 'offline'
const fileSchema = z.strictObject({
  head: z.string(),
  thread: z.record(z.string(), z.unknown()),
  error: z.string().nullable(),
})

export class FixturePeer implements Reader {
  constructor(private readonly directory: string) {
    mkdirSync(directory, { recursive: true, mode: 0o700 })
  }
  probe() {
    return {
      version: 't3 v0.1.16',
      listHelp: 'FLAGS\n  --project string\n  --json',
      showHelp: 'FLAGS\n  --json',
    }
  }
  #path(run: Run) {
    const { projectId, runId } = Run.parse(run)
    return join(this.directory, projectId + '-' + runId + '.json')
  }
  #read(run: Run) {
    return fileSchema.parse(JSON.parse(readFileSync(this.#path(run), 'utf8')))
  }
  list(run: Run) {
    return [this.#read(run).thread]
  }
  show(_id: string, run: Run) {
    return this.#read(run)
  }
  worktreeHead(_path: string, run: Run) {
    return this.#read(run).head
  }

  // Only the synthetic peer writes. Exclusive creation models a single external effect.
  submit(run: Run, scenario: Scenario) {
    if (scenario === 'offline') throw new Error('No receipt')
    const { branch, title, worktree } = identity(run)
    const id = createHash('sha256').update(title).digest('hex')
    const status = scenario === 'receipt-lost' ? 'completed' : scenario
    const thread = {
      title,
      branch,
      worktreePath: worktree,
      projectId: run.projectId,
      threadId:
        'mcp:' +
        id.slice(0, 8) +
        '-' +
        id.slice(8, 12) +
        '-4' +
        id.slice(13, 16) +
        '-a' +
        id.slice(17, 20) +
        '-' +
        id.slice(20, 32),
      latestRunId: id.slice(32),
      status,
      providerInstanceId: 'codex',
      runCount: 1,
      pendingRequestCount: 0,
    }
    const body = JSON.stringify({
      head: run.baseSha,
      thread,
      error: status === 'failed' ? 'Synthetic failure' : null,
    })
    writeFileSync(this.#path(run), scenario === 'interrupted' ? body.slice(0, 20) : body, {
      flag: 'wx',
      flush: true,
      mode: 0o600,
    })
    if (scenario === 'interrupted' || scenario === 'receipt-lost')
      throw new Error('Receipt unavailable')
  }
}
