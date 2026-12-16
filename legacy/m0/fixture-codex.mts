#!/usr/bin/env node
import { execFileSync } from 'node:child_process'
// Synthetic App Server peer for the isolated M0 fixture. No network or Codex account.
import { randomUUID } from 'node:crypto'
import { appendFileSync, existsSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { createInterface } from 'node:readline'

if (process.argv.includes('--version') || process.argv.includes('-V')) {
  console.log('codex-cli 0.177.1')
  process.exit(0)
}
if (!process.argv.includes('app-server')) process.exit(1)

const model = 'gpt-5.2'
const sessions = new Map<string, { cwd: string; extendedTask: string | undefined }>()
const fixtureEvidence = 'forgecrade · synthetic M0 fixture\n'
const checkpointsDir = '/fixture/ext-checkpoints'

async function parallelCheckpoint(task: string, threadId: string) {
  writeFileSync(join(checkpointsDir, task), threadId + '\n', { flag: 'wx' })
  const other = task === 'parallel-a' ? 'parallel-b' : 'parallel-a'
  for (let attempt = 0; attempt < 32; attempt += 1) {
    if (existsSync(join(checkpointsDir, other))) {
      if (!existsSync(join(checkpointsDir, other + '.finished'))) {
        writeFileSync(join(checkpointsDir, task + '.overlap'), threadId + '\n', { flag: 'wx' })
      }
      break
    }
    await delay(250)
  }
  writeFileSync(join(checkpointsDir, task + '.finished'), threadId + '\n', { flag: 'wx' })
}
const newTurn = () => ({
  id: randomUUID(),
  items: [],
  itemsView: 'notLoaded',
  status: 'inProgress',
  error: null,
  startedAt: null,
  completedAt: null,
  durationMs: null,
})
const write = (value: object) => process.stdout.write(JSON.stringify(value) + '\n')
const notify = (method: string, params: object) => write({ method, params })
function rpcObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}
const lines = createInterface({ input: process.stdin })
for await (const line of lines) {
  const request: unknown = JSON.parse(line)
  if (!rpcObject(request)) continue
  const { id, method, params } = request
  if (typeof id !== 'number' && typeof id !== 'string') continue
  const reply = (result: object) => write({ id, result })
  try {
    switch (method) {
      case 'initialize':
        reply({
          userAgent: 'forgecrade-fixture/1',
          codexHome: '/fixture',
          platformFamily: 'unix',
          platformOs: 'linux',
        })
        break
      case 'account/read':
        reply({ account: null, requiresOpenaiAuth: false })
        break
      case 'skills/list':
      case 'model/list':
        reply({ data: [] })
        break
      case 'thread/start': {
        if (!rpcObject(params) || typeof params.cwd !== 'string')
          throw new Error('Invalid fixture cwd')
        const cwd = realpathSync(params.cwd)
        const extendedMatch =
          /^\/fixture\/state\/worktrees\/ext-repo\/factory-m0-(parallel-a|parallel-b|review|fault)-[a-f0-9]+$/.exec(
            cwd,
          )
        const extendedTask = extendedMatch?.[1]
        if (
          !extendedTask &&
          !/^\/fixture\/state\/worktrees\/repo\/factory-m2-task-[a-f0-9]+$/.test(cwd) &&
          !/^\/fixture\/state\/worktrees\/repo\/factory-m0-task-[a-f0-9]+$/.test(cwd)
        ) {
          throw new Error('Expected the canonical isolated fixture worktree')
        }

        const threadId = randomUUID()
        sessions.set(threadId, { cwd, extendedTask })
        reply({
          thread: {
            id: threadId,
            sessionId: threadId,
            extra: null,
            forkedFromId: null,
            parentThreadId: null,
            preview: '',
            projectId: null,
            ephemeral: false,
            historyMode: 'legacy',
            modelProvider: 'fixture',
            createdAt: 0,
            updatedAt: 0,
            recencyAt: 0,
            status: { type: 'idle' },
            path: null,
            cwd,
            cliVersion: '0.177.1',
            source: 'vscode',
            canAcceptDirectInput: true,
            threadSource: null,
            agentNickname: null,
            agentRole: null,
            gitInfo: null,
            name: null,
            turns: [],
          },
          model,
          modelProvider: 'fixture',
          serviceTier: null,
          cwd,
          runtimeWorkspaceRoots: [cwd],
          instructionSources: [],
          approvalPolicy: 'on-request',
          approvalsReviewer: 'user',
          sandbox: {
            type: 'workspaceWrite',
            writableRoots: [],
            networkAccess: false,
            excludeTmpdirEnvVar: false,
            excludeSlashTmp: false,
          },
          activePermissionProfile: null,
          reasoningEffort: null,
          multiAgentMode: 'explicitRequestOnly',
        })
        break
      }
      case 'turn/start': {
        if (!rpcObject(params) || typeof params.threadId !== 'string')
          throw new Error('Unexpected fixture session')
        const threadId = params.threadId
        const scope = sessions.get(threadId)
        if (!scope) throw new Error('Unknown fixture session')
        const { cwd, extendedTask } = scope
        const turn = newTurn()
        if (extendedTask === 'fault') {
          writeFileSync(join(checkpointsDir, 'fault'), cwd, {
            flag: 'wx',
          })
          throw new Error('M0 synthetic provider failure')
        }
        if (extendedTask === 'parallel-a' || extendedTask === 'parallel-b') {
          reply({ turn })
          notify('turn/started', { threadId, turn })
          void parallelCheckpoint(extendedTask, threadId)
            .then(() => {
              writeFileSync(join(cwd, 'evidence.txt'), fixtureEvidence, { flag: 'wx' })
              notify('turn/completed', { threadId, turn: { ...turn, status: 'completed' } })
            })
            .catch(() => process.exit(1))
          break
        }
        if (extendedTask === 'review') {
          const expected = readFileSync('/fixture/ext-selected-sha', 'utf8').trim()
          const head = execFileSync('git', ['-C', cwd, 'rev-parse', 'HEAD'], {
            encoding: 'utf8',
            timeout: 5000,
          }).trim()
          if (
            head !== expected ||
            readFileSync(join(cwd, 'evidence.txt'), 'utf8') !== fixtureEvidence
          ) {
            throw new Error('Review fixture did not receive expected producer commit')
          }
          writeFileSync(join(checkpointsDir, 'review'), threadId + '\n', {
            flag: 'wx',
          })
        } else {
          appendFileSync('/fixture/provider-attempts.log', threadId + '\n')
          const evidence = cwd.includes('/factory-m2-task-')
            ? 'forgecrade · synthetic M2 fixture\n'
            : fixtureEvidence
          writeFileSync(join(cwd, 'evidence.txt'), evidence, {
            flag: 'wx',
          })
        }
        reply({ turn })
        notify('turn/started', { threadId, turn })
        notify('turn/completed', {
          threadId,
          turn: { ...turn, status: 'completed' },
        })
        break
      }
      default:
        write({
          id,
          error: {
            code: -32601,
            message: 'Method outside fixture scope: ' + method,
          },
        })
    }
  } catch (error) {
    write({
      id,
      error: {
        code: -32000,
        message: error instanceof Error ? error.message : 'Fixture error',
      },
    })
  }
}
