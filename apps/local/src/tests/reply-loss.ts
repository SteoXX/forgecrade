// Test-only adapter boundary. The coordinator must never see the first completed
// review. No provider data is changed, injected into T3, or used to repair state.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { z } from 'zod'
import { T3Turns, turnReceipt, type T3PlanPort } from '@forgecrade/runtime'
import { parseMinutesVerdict } from '@forgecrade/contracts'

const detail = z.object({
  thread: z.object({
    status: z.literal('completed'),
    providerInstanceId: z.literal('codex'),
    model: z.literal('gpt-6-luna'),
    title: z.string(),
    runCount: z.literal(1),
    pendingRequestCount: z.literal(0),
    projectId: z.string(),
    threadId: z.string(),
    latestRunId: z.string(),
  }),
  messages: z.array(z.object({ role: z.string(), runId: z.string(), text: z.string() })),
  error: z.null(),
})

function digestOf(project: string, thread: string, run: string, sha: string, output: string) {
  return createHash('sha256')
    .update(JSON.stringify([project, thread, run, sha, output]))
    .digest('hex')
}
export function fingerprint(value: unknown) {
  const { output, turn } = turnReceipt.parse(value)
  const { projectId, threadId, runId, inputSha } = turn
  return digestOf(projectId, threadId, runId, inputSha, output)
}

// The hook is scoped to the test process. Guard starts independently of the
// runtime's own intent and keep a trace even of a blocked duplicate attempt.
export function instrument(tracker: typeof import('node:test').mock, dir: string, first: boolean) {
  const result = T3Turns.prototype.result
  tracker.method(
    T3Turns.prototype,
    'result',
    async function (this: T3Turns, ...params: Parameters<typeof result>) {
      const [binding] = params
      const role = binding.key.split('-').at(-1)
      assert.ok(role === 'minutes' || role === 'inspect')
      const port: T3PlanPort = Reflect.get(this, 'port')
      const cli = port.cli.bind(port)
      const intercept: T3PlanPort['cli'] = async (args, signal, authorize) => {
        assert.equal(args[0], 'thread')
        if (args[1] === 'start') {
          const file = join(dir, role + '.start')
          if (!first || existsSync(file)) {
            writeFileSync(join(dir, 'blocked'), 'duplicate')
            throw new Error('Unexpected start')
          }
          assert.ok(authorize)
          writeFileSync(file, binding.key, { flag: 'wx' })
        } else {
          assert.ok(['list', 'show'].includes(args[1] ?? '') && !authorize)
        }
        const raw = await cli(args, signal, authorize)
        if (role !== 'inspect' || args[1] !== 'show') return raw
        const value = JSON.parse(raw)
        if (value.thread?.status !== 'completed') return raw
        const { thread, messages } = detail.parse(value)
        assert.equal(thread.threadId, args[2])
        assert.equal(thread.title, 'forgecrade ' + binding.key + ' ' + binding.sha)
        const runId = thread.latestRunId
        const output = messages
          .slice()
          .reverse()
          .find((m) => m.role === 'assistant' && m.runId === runId)
          ?.text.trim()
        assert.ok(output)
        parseMinutesVerdict(output, binding.sha)
        const digest = digestOf(thread.projectId, thread.threadId, runId, binding.sha, output)
        const held = join(dir, 'held')
        if (first) {
          writeFileSync(held, digest, { flag: 'wx' })
          throw new Error('Test: terminal review not delivered')
        }
        assert.equal(readFileSync(held, 'utf8'), digest)
        writeFileSync(join(dir, 'observed'), digest, { flag: 'wx' })
        return raw
      }
      const hook = tracker.method(port, 'cli', intercept)
      try {
        return await result.apply(this, params)
      } finally {
        hook.mock.restore()
      }
    },
  )
}
