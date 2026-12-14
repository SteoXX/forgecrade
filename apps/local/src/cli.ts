import { initializePilot, pilotLocal, pilotReport, PilotProjects } from './pilot.js'
import { Projects } from './projects.js'
import { previewCli, previewCommands } from './preview-cli.js'
import { closeSync, mkdirSync, mkdtempSync, rmSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { Decision, PlanOutput, PlanAudit, PlanControl } from '@forgecrade/contracts'
import { replayPlan } from '@forgecrade/domain'
import { Planner } from './plan.js'
import { TaskService } from './task.js'
import {
  InvoiceRepository,
  acquireDirectory,
  directory as canonical,
  LocalProjects,
  FixturePeer,
  ToyRepository,
  ToyPeer,
  T3InvoiceRepository,
} from '@forgecrade/runtime'
import { Store } from '@forgecrade/store'
import { FixtureService, project, seed } from './service.js'

// Keep diagnostic reads compatible with a running service. The shared lock
// excludes maintenance and the snapshot checks stability before returning data.
async function inspectState(directory: string, command: 'inspect' | 'plan-audit') {
  const { observerSnapshot } = await import('./worker-snapshot.js')
  const fd = acquireDirectory(directory, undefined, true)
  try {
    const copy = observerSnapshot(directory, fd)
    try {
      // Store may migrate an older schema. Only its disposable copy is writable.
      const store = new Store(copy.journal.databasePath)
      try {
        if (command === 'inspect') return store.project(project)
        const events = store.plans.events()
        if (events.length) replayPlan(events)
        return PlanAudit.parse(events)
      } finally {
        store.close()
      }
    } finally {
      copy.close()
    }
  } finally {
    closeSync(fd)
  }
}

async function main() {
  const command = process.argv[2]
  const pilot =
    command === 'pilot' ||
    command === 'pilot-init' ||
    command === 'pilot-audit' ||
    ((command === 'snapshot' || command === 'restore') && process.argv[3] === 'pilot')
  const application = fileURLToPath(new URL('../../../', import.meta.url))
  const preview = previewCommands.find((item) => item === command)
  if (preview) {
    process.umask(0o077)
    await previewCli(preview, process.argv.slice(3), application)
    return
  }
  const pilotState = join(application, '.forgecrade', 'pilot')
  if (pilot) {
    process.umask(0o077)
    if (
      process.env.FORGECRADE_PROJECT_ROOT !== undefined ||
      process.platform !== 'linux' ||
      process.arch !== 'x64'
    )
      throw new Error('Unsupported pilot')
    const { inspectEngine, probeSandbox } = await import('../../../scripts/engine.mjs')
    const platform = inspectEngine('pilot', command === 'pilot-audit' ? 'inspect' : 'launch')
    if (platform !== 'Linux x64') throw new Error('Unsupported platform')
    if (command === 'pilot-init' || command === 'pilot-audit') {
      if (process.argv.length !== 3) throw new Error('Unexpected options')
      if (command === 'pilot-init') probeSandbox()
      console.log(
        JSON.stringify(
          command === 'pilot-init'
            ? initializePilot(pilotState)
            : pilotReport(pilotState, pilotLocal(pilotState, application)),
        ),
      )
      return
    }
    if (command === 'pilot' && process.argv.length !== 3) throw new Error('Unexpected options')
    const local = pilotLocal(pilotState, application)
    if (command === 'pilot')
      await local
        .inspect('Pilot', AbortSignal.timeout(4000))
        .then(({ repo }) => local.branches(repo, AbortSignal.timeout(4000)))
  }
  if (command === 'observe-worker') {
    process.umask(0o077)
    const { observeWorker } = await import('./worker-observer.js')
    const state = canonical(
      join(fileURLToPath(new URL('../../../.forgecrade/t3-plan/', import.meta.url)), '.'),
    )
    const projects = new LocalProjects(
      process.env.FORGECRADE_PROJECT_ROOT ?? join(state, 'projects'),
      fileURLToPath(new URL('../../../', import.meta.url)),
    )
    const report = await observeWorker(state, projects, process.argv.slice(3))
    console.log(JSON.stringify(report))
    if (report.reason !== 'evidence_verified') process.exitCode = 2
    return
  }
  if (command === 'snapshot' || command === 'restore') {
    process.umask(0o077)
    const mode = process.argv[3]
    if (mode !== 'local' && mode !== 't3' && mode !== 'pilot')
      throw new Error('Explicit source required')
    const root = pilot
      ? pilotState
      : canonical(
          fileURLToPath(
            new URL(
              mode === 'local' ? '../../../.forgecrade' : '../../../.forgecrade/t3-plan',
              import.meta.url,
            ),
          ),
        )
    const { snapshot, restore } = await import('./archive.js')
    if (process.argv.length !== (command === 'snapshot' ? 4 : 5))
      throw new Error('Unexpected options')
    console.log(
      JSON.stringify(
        command === 'snapshot'
          ? snapshot(root)
          : restore(
              root,
              process.argv[4] ?? '',
              pilot ? pilotLocal(root, application).scope : undefined,
            ),
      ),
    )
    return
  }
  if (
    !command ||
    ![
      'plan',
      'plan-decision',
      'plan-control',
      'plan-start',
      'plan-audit',
      'backup-check',
      'migrate',
      'seed',
      'inspect',
      'decision',
      'pilot',
      'serve',
      'serve-t3',
      'preview',
      'preview-mobile',
    ].includes(command)
  ) {
    throw new Error('Unsupported command')
  }
  // Read the full control request before contending for SQLite's writer lock.
  const control =
    command === 'plan-control' ? PlanControl.parse(JSON.parse(readFileSync(0, 'utf8'))) : undefined
  const temporary = command === 'preview' || command === 'preview-mobile'
  const live = command === 'serve-t3'
  const lifetime = new AbortController()
  if (!temporary) {
    process.umask(0o077)
    const { inspectEngine, probeSandbox, probeLoopback, report } =
      await import('../../../scripts/engine.mjs')
    try {
      if (!pilot)
        inspectEngine(
          live,
          command === 'inspect' || command === 'plan-audit' ? 'inspect' : 'launch',
        )
      if (pilot || live || command === 'serve') {
        probeSandbox()
        await probeLoopback()
      }
    } catch (error) {
      report(error)
      return
    }
  }
  const directory = pilot
    ? pilotState
    : temporary
      ? mkdtempSync(join(tmpdir(), 'forgecrade-ui-'))
      : fileURLToPath(
          new URL(
            live ? '../../../.forgecrade/t3-plan/' : '../../../.forgecrade/',
            import.meta.url,
          ),
        )
  if (command === 'inspect' || command === 'plan-audit') {
    console.log(JSON.stringify(await inspectState(join(directory, '.'), command)))
    return
  }
  mkdirSync(directory, { recursive: true, mode: 0o700 })
  // Shared for the entire CLI lifetime, including listener shutdown and pending writes.
  if (!temporary) acquireDirectory(join(directory, '.'), undefined, true)
  if (pilot || live || command === 'serve') {
    // The listener closes before onClose drains the writers. Retain the service
    // flock until process exit, separately from the shared maintenance lock.
    const owner = join(directory, 'service-owner')
    mkdirSync(owner, { recursive: true, mode: 0o700 })
    try {
      acquireDirectory(owner)
    } catch {
      console.error('Local service ownership unavailable. Wait for shutdown before restarting.')
      process.exitCode = 1
      return
    }
  }
  const store = new Store(join(directory, 'state.sqlite'))
  const cleanup = () => {
    lifetime.abort()
    store.close()
    if (temporary) rmSync(directory, { recursive: true })
  }
  let listening = false
  try {
    if (command === 'backup-check') {
      const backup = store.backup()
      try {
        console.log(JSON.stringify(backup.restore()))
      } finally {
        backup.dispose()
      }
      return
    }
    const print = (value: unknown) => console.log(JSON.stringify(PlanOutput.parse(value)))
    if (command === 'plan' || command.startsWith('plan-')) {
      const root = join(directory, 'invoice')
      mkdirSync(root, { recursive: true, mode: 0o700 })
      const planner = new Planner(store.plans, new InvoiceRepository(root))
      if (control) print(planner.control(control))
      else if (command === 'plan') print(await planner.run())
      else {
        const input: unknown = JSON.parse(readFileSync(0, 'utf8'))
        if (command === 'plan-start') print(await planner.run('standard', input))
        else print(planner.decide(input))
      }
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
    if (!pilot) seed(new FixtureService(store, new FixturePeer(join(directory, 'peer'))))
    if (command === 'seed') {
      console.log(JSON.stringify(store.project(project)))
      return
    }
    const port = command === 'preview-mobile' ? 4175 : temporary ? 4174 : 4317
    const taskRoot = join(directory, 'toy')
    mkdirSync(taskRoot, { recursive: true, mode: 0o700 })
    const git = new ToyRepository(taskRoot)
    const task = new TaskService(store.journal, git, new ToyPeer(git))
    if (!pilot) task.recover()
    const { dashboard } = await import('./dashboard.js')
    const { createServer } = await import('./server.js')
    const invoiceRoot = join(directory, 'invoice')
    mkdirSync(invoiceRoot, { recursive: true, mode: 0o700 })
    const invoice = live
      ? new T3InvoiceRepository(
          invoiceRoot,
          (await import('./t3-session.js')).t3Session(directory, invoiceRoot, lifetime.signal),
          lifetime.signal,
        )
      : new InvoiceRepository(invoiceRoot)
    if (temporary) await new Planner(store.plans, invoice).run()
    const beta = dashboard(task, store.plans, invoice)
    const minutes = live
      ? new (await import('./format.js')).FormatService(join(directory, 'minutes'), lifetime.signal)
      : undefined
    const configured = process.env.FORGECRADE_PROJECT_ROOT
    const root = configured ?? join(directory, 'projects')
    if (!temporary && !configured) mkdirSync(root, { recursive: true, mode: 0o700 })
    const projects = pilot
      ? new PilotProjects(store.projects, pilotLocal(pilotState, application), lifetime.signal)
      : temporary
        ? undefined
        : new Projects(
            store.projects,
            new LocalProjects(root, fileURLToPath(new URL('../../../', import.meta.url))),
            lifetime.signal,
            live,
          )
    const app = createServer(
      (id) => store.project(id),
      project,
      port,
      pilot ? undefined : task,
      beta,
      minutes,
      projects,
      pilot,
    )
    app.addHook('preClose', async () => lifetime.abort())
    app.addHook('onClose', async () => {
      lifetime.abort()
      await beta.wait()
      await minutes?.wait()
      await projects?.wait()
      cleanup()
    })
    await app.listen({ host: '127.0.0.1', port })
    listening = true
    try {
      projects?.recover()
      beta.recover()
    } catch (error) {
      await app.close()
      throw error
    }
    const stop = () => {
      void app.close()
    }
    process.once('SIGINT', stop)
    process.once('SIGTERM', stop)
    console.log(
      'Forgecrade · ' +
        (pilot ? 'Pilot offline' : live ? 'T3 / Codex fixture' : 'synthetic fixture') +
        ' · http://127.0.0.1:' +
        port +
        '/beta',
    )
  } finally {
    if (!listening) cleanup()
  }
}
main().catch((error: unknown) => {
  if (
    process.argv[2] === 'plan-control' &&
    error instanceof Error &&
    'code' in error &&
    error.code === 'ERR_SQLITE_ERROR' &&
    'errcode' in error &&
    typeof error.errcode === 'number' &&
    (error.errcode & 255) === 5
  ) {
    console.error(
      JSON.stringify({
        code: 'SQLITE_BUSY',
        message:
          'Control not confirmed. Wait for the writer to finish and retry the identical request with the same UUID.',
      }),
    )
    process.exitCode = 75
    return
  }
  console.error('Local operation rejected or unavailable. Check command, state and runtime.')
  process.exitCode = 1
})
