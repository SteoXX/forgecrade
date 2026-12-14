import { join } from 'node:path'
import { InvoiceRepository, LocalProjects, ToyPeer, ToyRepository } from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { dashboard } from '../dashboard.js'
import { Projects } from '../projects.js'
import { createServer } from '../server.js'
import { project } from '../service.js'
import { TaskService } from '../task.js'

const [, , root, rawPort] = process.argv
if (!root || !rawPort) throw new Error('Missing test directory or port')
const lifetime = new AbortController()
const store = new Store(join(root, 'state.sqlite'))
const toy = new ToyRepository(root)
const task = new TaskService(store.journal, toy, new ToyPeer(toy))
const board = dashboard(task, store.plans, new InvoiceRepository(root))
const projects = new Projects(
  store.projects,
  new LocalProjects(join(root, 'projects'), root),
  lifetime.signal,
)
const app = createServer(
  (id) => store.project(id),
  project,
  Number(rawPort),
  task,
  board,
  undefined,
  projects,
)
app.addHook('onClose', async () => {
  lifetime.abort()
  await Promise.all([board.wait(), projects.wait()])
  store.close()
})
await app.listen({ host: '127.0.0.1', port: Number(rawPort) })
projects.recover()
process.once('SIGTERM', () => void app.close())
console.log('READY')
