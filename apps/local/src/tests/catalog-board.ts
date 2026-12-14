// Dedicated loopback child. Only the pinned synthetic request can reach the scheduler.
import assert from 'node:assert/strict'
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { type IntakeCommand, type Registration, workFiles } from '@forgecrade/contracts'
import { InvoiceRepository, LocalProjects, ToyPeer, ToyRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { dashboard } from '../dashboard.js'
import { Projects } from '../projects.js'
import { createServer } from '../server.js'
import { project } from '../service.js'
import { TaskService } from '../task.js'
import { Workflows } from '../workflow.js'
import { performWork } from '../work-provider.js'
import { catalogBase } from '../work-git.js'
import { generate, goal } from './catalog.js'
import { scoreCatalog } from './catalog-check.js'

const [, , directory, mode] = process.argv
assert.ok(process.send && directory && (mode === 'peer' || mode === 'live'))
const root = directory
const live = mode === 'live'
const lifetime = new AbortController()
const store = new Store(join(root, 'state.sqlite'))
const toy = new ToyRepository(root)
const task = new TaskService(store.journal, toy, new ToyPeer(toy))
const board = dashboard(task, store.plans, new InvoiceRepository(root))
const local = new LocalProjects(join(root, 'projects'), root)
function record(name: string, value: unknown) {
  writeFileSync(join(root, name), JSON.stringify(value), { flag: 'wx' })
}
const flows = new Workflows(
  store.projects,
  local,
  lifetime.signal,
  live,
  undefined,
  async (job) => {
    const { a, run, signal } = job
    assert.ok(['trim', 'examples', 'upper', 'qa', 'review'].includes(a.task))
    assert.equal(a.number, 1)
    record(a.task + '.start', { ...a, start: Date.now() })
    const result = await performWork(job)
    const { verdict, commit, turn, checks } = result
    if (a.task === 'qa' && verdict === 'passed') {
      const score = await scoreCatalog(join(root, 'workflows', run.id, 'repo'), a.input, signal)
      record('score', score)
      assert.ok(score.pass === score.total && score.regression)
    }
    record(a.task + '.end', {
      commit,
      verdict,
      checks,
      end: Date.now(),
      from: turn?.startedAt,
      to: turn?.completedAt,
    })
    return result
  },
  { source: join(local.root, 'Library'), generate },
)

class CatalogProjects extends Projects {
  override async register(input: Registration) {
    assert.equal(input.name, 'Library')
    return super.register(input)
  }
  override async restore(): Promise<never> {
    throw new Error('Temporary profile')
  }
  override async command(id: string, input: IntakeCommand) {
    switch (input.action) {
      case 'configure':
        assert.equal(input.profile, 'test')
        break
      case 'start':
        assert.equal(input.branch, 'main')
        assert.equal(input.sha, catalogBase)
        assert.equal(input.profile, 'test')
        assert.equal(input.request, goal.request)
        assert.equal(input.criteria, goal.criterion)
        assert.equal(input.priority, 'normal')
        assert.equal(input.seconds, 15)
        assert.equal(input.question, '')
        break
      case 'compose':
        assert.deepEqual(input.selection, {
          files: workFiles,
          operations: ['trim', 'upper'],
          input: goal.input,
          expected: goal.expected,
        })
        break
      case 'launch':
        assert.equal(input.mode, live ? 't3' : 'local')
        assert.equal(input.sha, catalogBase)
        break
      case 'decide':
        assert.equal(input.choice, 'approve')
        assert.equal(input.gate.candidate, readFileSync(join(root, 'approved'), 'utf8'))
        break
      default:
        throw new Error('Unsupported benchmark action')
    }
    record(input.action + '.command', input.key)
    return super.command(id, input)
  }
}
const projects = new CatalogProjects(store.projects, local, lifetime.signal, live, undefined, flows)
const app = createServer((id) => store.project(id), project, 4317, task, board, undefined, projects)
app.addHook('onClose', async () => {
  lifetime.abort()
  await Promise.all([board.wait(), projects.wait()])
  store.close()
})
await app.listen({ host: '127.0.0.1', port: 4317 })
projects.recover()
process.once('SIGTERM', () => void app.close())
process.send('ready')
