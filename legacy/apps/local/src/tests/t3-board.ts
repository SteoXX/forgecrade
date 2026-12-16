import { execFileSync } from 'node:child_process'
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  writeFileSync,
} from 'node:fs'
import { join } from 'node:path'
import { T3InvoiceRepository, ToyPeer, ToyRepository, type T3PlanPort } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { dashboard } from '../dashboard.js'
import { createServer } from '../server.js'
import { project } from '../service.js'
import { TaskService } from '../task.js'

const [, , root, rawPort, scenario] = process.argv
if (
  !root ||
  !rawPort ||
  ![
    'lost',
    'unknown',
    'mutated',
    'late',
    'preflight',
    'prepare',
    'cancel',
    'publisher',
    'postcommit',
    'expired',
    'empty',
    'truncated',
    'index',
    'replace',
    'postindex',
    'duplicate',
    'claimed',
  ].includes(scenario ?? '')
)
  throw new Error('Invalid controlled fixture configuration')
const port = Number(rawPort)
const directory = join(root, 'invoice')
const effects = join(root, 'effects')
const worktrees = join(root, 'worktrees')
for (const path of [directory, effects, worktrees]) mkdirSync(path, { recursive: true })
const lifetime = new AbortController()

type Effect = {
  title: string
  projectId: string
  threadId: string
  latestRunId: string
  branch: string
  worktreePath: string
  output: string
}
const load = (id: string): Effect => JSON.parse(readFileSync(join(effects, id + '.json'), 'utf8'))
let failPreparation = scenario === 'prepare'
let offset = 0
let failPreflight = scenario === 'preflight'
const lose = ['lost', 'unknown', 'empty', 'truncated'].includes(scenario ?? '')
const issuedHere = new Set<string>()
const peer: T3PlanPort = {
  worktrees,
  interval() {
    return { startedAt: 10, completedAt: 20 }
  },
  async cli(args, signal, authorize) {
    signal.throwIfAborted()
    const [noun, verb] = args
    if (noun === 'thread' && verb === 'start') {
      if (!authorize) throw new Error('Missing lease')
      if (scenario === 'expired') {
        await new Promise((resolve) => setTimeout(resolve, 10))
        offset = 9000
      }
      authorize()
      const field = (name: string) => {
        const value = args[args.indexOf(name) + 1]
        if (!value) throw new Error('Missing fixture argument')
        return value
      }
      const branch = field('--branch')
      const title = field('--title')
      const input = field('--worktree')
      const repo = args[2]
      if (!repo || repo !== join(directory, 'repo') || !/^[a-f0-9]{40}$/.test(input))
        throw new Error('Unexpected fixture repository')
      const task = /\/(net-1|tax-1|total-1|review)$/.exec(branch)?.[1]
      if (!task) throw new Error('Unexpected task')
      appendFileSync(join(effects, '../submissions.log'), task + '\n')
      const id = 'controlled-' + task
      const path = join(worktrees, id)
      const output =
        task === 'net-1'
          ? '100'
          : task === 'tax-1'
            ? '22'
            : task === 'total-1'
              ? '122'
              : 'APPROVE ' + input
      execFileSync('git', ['-C', repo, 'worktree', 'add', '-q', '-b', branch, path, input])
      const effect: Effect = {
        branch,
        title,
        worktreePath: path,
        output,
        projectId: 'controlled-fixture',
        threadId: id,
        latestRunId: 'run:' + id,
      }
      issuedHere.add(id)
      writeFileSync(join(effects, id + '.json'), JSON.stringify(effect), { flag: 'wx' })
      if (id === 'controlled-tax-1' && lose) throw new Error('Launch reply lost')
      return JSON.stringify(effect)
    }
    const ids = readdirSync(effects).map((name) => name.slice(0, -5))
    if (noun === 'thread' && verb === 'list') {
      if (scenario === 'claimed')
        return JSON.stringify(
          ids.flatMap((id) => {
            const item = load(id)
            return [
              { ...item, latestRunId: null },
              { ...item, title: 'Other task', threadId: 'other-' + id },
            ]
          }),
        )
      if (scenario === 'duplicate' && ids[0]) {
        const rows = ids.map(load)
        return JSON.stringify([
          ...rows,
          { ...load(ids[0]), title: 'Unrelated task', latestRunId: null },
        ])
      }
      if (failPreflight) {
        failPreflight = false
        return '{}'
      }
      return JSON.stringify(
        ids
          .filter(
            (id) =>
              id !== 'controlled-tax-1' || !lose || (scenario !== 'unknown' && !issuedHere.has(id)),
          )
          .map(load),
      )
    }
    if (noun === 'thread' && verb === 'show' && args[2]) {
      const thread = load(args[2])
      return JSON.stringify({
        thread: {
          ...thread,
          status:
            scenario === 'cancel' &&
            !readdirSync(join(directory, 't3-receipts')).some((name) => name.endsWith('.cancel'))
              ? 'running'
              : 'completed',
          providerInstanceId: 'codex',
          model: 'gpt-6-luna',
          runCount: 1,
          pendingRequestCount: 0,
        },
        messages: [{ text: thread.output, role: 'assistant', runId: thread.latestRunId }],
        error: null,
      })
    }
    throw new Error('Unexpected controlled peer command')
  },
}
class TestInvoice extends T3InvoiceRepository {
  override prepare(...args: Parameters<T3InvoiceRepository['prepare']>) {
    if (failPreparation && args[0].task === 'tax') {
      failPreparation = false
      throw new Error('Temporary preparation failure')
    }
    return super.prepare(...args)
  }

  protected override publishCandidate(cwd: string, fd: number, input: unknown) {
    const outcome = super.publishCandidate(cwd, fd, input)
    if (['publisher', 'postcommit', 'replace', 'postindex'].includes(scenario ?? '')) {
      const sha = this.target()
      if (!sha) throw new Error('Expected committed ref')
      writeFileSync(join(directory, 'publish.log'), sha, { flag: 'wx' })
      if (scenario === 'postcommit') writeFileSync(join(cwd, 'total.txt'), '999\n')
      process.kill(process.pid, 'SIGKILL')
    }
    return outcome
  }

  override commit(...args: Parameters<T3InvoiceRepository['commit']>) {
    appendFileSync(join(effects, '../commits.log'), args[1].task + '\n')
    return super.commit(...args)
  }

  override testedCandidate(plan: Parameters<T3InvoiceRepository['testedCandidate']>[0]) {
    const tested = super.testedCandidate(plan)
    if ((scenario === 'late' || scenario === 'index') && plan.status === 'approved') {
      writeFileSync(join(root ?? '', 'mutation.json'), JSON.stringify(tested.sha), { flag: 'wx' })
      if (scenario === 'index')
        execFileSync('git', ['-C', tested.path, 'update-index', '--chmod=+x', '--', 'total.txt'])
      else writeFileSync(join(tested.path, 'total.txt'), '999\n')
    }
    return tested
  }

  override integrate(...args: Parameters<T3InvoiceRepository['integrate']>) {
    const [plan, , owner] = args
    if (scenario === 'mutated' && owner && plan.decision?.choice === 'approve') {
      writeFileSync(
        join(root ?? '', 'mutation.json'),
        JSON.stringify(plan.decision.gate.candidateSha),
        { flag: 'wx' },
      )
      writeFileSync(join(directory, 'total-1', 'total.txt'), '999\n')
    }
    return super.integrate(...args)
  }
}

const store = new Store(join(root, 'state.sqlite'), () => Date.now() + offset)
const toy = new ToyRepository(root)
const task = new TaskService(store.journal, toy, new ToyPeer(toy))
const board = dashboard(task, store.plans, new TestInvoice(directory, peer, lifetime.signal))
const app = createServer((id) => store.project(id), project, port, task, board)
app.addHook('onClose', async () => {
  lifetime.abort()
  await board.wait()
  store.close()
})
await app.listen({ host: '127.0.0.1', port })
if (existsSync(join(effects, 'controlled-tax-1.json'))) board.recover()
process.once('SIGTERM', () => void app.close())
console.log('READY')
