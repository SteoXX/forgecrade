import { checkProvider } from '@forgecrade/runtime'
import { peerSuggestion } from '../suggestion.js'
import { appendFileSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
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
  false,
  process.argv[4] === 'controlled'
    ? async (text, signal) => {
        appendFileSync(join(root, 'peer.log'), 'start\n')
        if (text === 'converti il testo in minuscolo')
          checkProvider({ code: 'rate_limit_exceeded' })
        if (text === 'converti il testo in maiuscolo')
          checkProvider({ code: 'usage_limit_reached' })
        if (text === 'togli gli spazi esterni') await delay(60000, undefined, { signal })
        return peerSuggestion(text)
      }
    : undefined,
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
