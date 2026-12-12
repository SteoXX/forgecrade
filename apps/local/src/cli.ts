import { mkdirSync, mkdtempSync, rmSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { Decision } from '@forgecrade/contracts'
import { Planner } from './plan.js'
import { TaskService } from './task.js'
import { InvoiceRepository, FixturePeer, ToyRepository, ToyPeer } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { createServer } from './server.js'
import { FixtureService, project, seed } from './service.js'

async function main() {
  const command = process.argv[2]
  if (
    !command ||
    ![
      'plan',
      'plan-decision',
      'migrate',
      'seed',
      'inspect',
      'decision',
      'serve',
      'preview',
      'preview-mobile',
    ].includes(command)
  ) {
    throw new Error('Unsupported command')
  }
  const temporary = command === 'preview' || command === 'preview-mobile'
  const directory = temporary
    ? mkdtempSync(join(tmpdir(), 'forgecrade-ui-'))
    : fileURLToPath(new URL('../../../.forgecrade/', import.meta.url))
  mkdirSync(directory, { recursive: true, mode: 0o700 })
  const store = new Store(join(directory, 'state.sqlite'))
  const cleanup = () => {
    store.close()
    if (temporary) rmSync(directory, { recursive: true })
  }
  let listening = false
  try {
    if (command === 'plan' || command === 'plan-decision') {
      const root = join(directory, 'invoice')
      mkdirSync(root, { recursive: true, mode: 0o700 })
      const planner = new Planner(store.plans, new InvoiceRepository(root))
      const plan =
        command === 'plan'
          ? await planner.run()
          : planner.decide(JSON.parse(readFileSync(0, 'utf8')))
      console.log(JSON.stringify(plan))
      return
    }
    if (command === 'migrate') {
      console.log('SQLite schema v' + store.version)
      return
    }
    if (command === 'decision') {
      const choice = Decision.parse(JSON.parse(readFileSync(0, 'utf8')))
      if (choice.projectId !== project) throw new Error('Outside fixture')
      console.log(JSON.stringify(store.decide(choice)))
      return
    }
    if (command !== 'inspect')
      seed(new FixtureService(store, new FixturePeer(join(directory, 'peer'))))
    if (command === 'seed' || command === 'inspect') {
      console.log(JSON.stringify(store.project(project)))
      return
    }
    const port = command === 'preview-mobile' ? 4175 : temporary ? 4174 : 4317
    const taskRoot = join(directory, 'toy')
    mkdirSync(taskRoot, { recursive: true, mode: 0o700 })
    const git = new ToyRepository(taskRoot)
    const task = new TaskService(store.journal, git, new ToyPeer(git))
    task.recover()
    const app = createServer((id) => store.project(id), project, port, task)
    app.addHook('onClose', async () => cleanup())
    await app.listen({ host: '127.0.0.1', port })
    listening = true
    const stop = () => {
      void app.close()
    }
    process.once('SIGINT', stop)
    process.once('SIGTERM', stop)
    console.log('Forgecrade · synthetic fixture · http://127.0.0.1:' + port + '/workspace')
  } finally {
    if (!listening) cleanup()
  }
}
main().catch(() => {
  console.error('Local operation rejected or unavailable. Check command, state and runtime.')
  process.exitCode = 1
})
