import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { cpSync, mkdirSync, mkdtempSync, rmSync, symlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { expect, test } from '@playwright/test'
import { dashboard } from '../apps/local/dist/dashboard.js'
import { Planner } from '../apps/local/dist/plan.js'
import { TaskService } from '../apps/local/dist/task.js'
import { InvoiceRepository, ToyPeer, ToyRepository } from '../packages/runtime/dist/index.js'
import { Store } from '../packages/store/dist/index.js'

test('annullamento CLI durante una prenotazione da riconciliare', async ({ page }) => {
  // The CLI resolves its database relative to its own module. Keep this run disposable.
  const root = mkdtempSync(join(tmpdir(), 'forge-cancel-'))
  const state = join(root, '.forgecrade')
  const invoice = join(state, 'invoice')
  const app = join(root, 'apps/local')
  mkdirSync(invoice, { recursive: true })
  const store = new Store(join(state, 'state.sqlite'))
  try {
    cpSync('scripts/engine.mjs', join(root, 'scripts/engine.mjs'))
    cpSync('apps/local/dist', join(app, 'dist'), { recursive: true })
    cpSync('apps/local/package.json', join(app, 'package.json'))
    symlinkSync(resolve('apps/local/node_modules'), join(app, 'node_modules'), 'dir')
    const git = new InvoiceRepository(invoice)
    git.prepare = () => {
      throw new Error('Interrupted before worktree creation')
    }
    const plan = await new Planner(store.plans, git).run()
    expect(plan.hold).toBe('uncertain')
    const toy = new ToyRepository(state)
    const board = dashboard(new TaskService(store.journal, toy, new ToyPeer(toy)), store.plans, git)
    // Each browser poll reads the actual projection from this test's SQLite journal.
    await page.route('**/api/beta', async (route) => {
      await route.fulfill({ json: await board.read(AbortSignal.timeout(5000)) })
    })
    await page.goto('/beta#invoice')
    const modules = page.locator('.module-grid')
    const recovery = page.getByText(/Per riconciliare/)
    await expect(recovery).toBeVisible()
    await expect(modules.getByText('Prenotato')).toHaveCount(2)
    execFileSync(process.execPath, [join(app, 'dist/cli.js'), 'plan-control'], {
      input: JSON.stringify({
        run: plan.seed.run,
        key: randomUUID(),
        actor: 'local-reviewer',
        action: 'cancel',
      }),
      stdio: ['pipe', 'ignore', 'ignore'],
      timeout: 10000,
    })
    await expect(page.locator('.inspector [aria-live]')).toHaveText('Piano annullato')
    await expect.soft(recovery).toHaveCount(0)
    await expect.soft(modules).not.toContainText(/Prenotato|In attesa/)
    await expect(modules.getByText('Annullato')).toHaveCount(4)
    await page.getByRole('button', { name: 'Log', exact: true }).press('Enter')
    await expect(page.getByRole('list').getByText('Turni prenotati', { exact: true })).toBeVisible()
    await expect(page.getByText('Comando locale · annullamento')).toBeVisible()
  } finally {
    await page.unrouteAll({ behavior: 'wait' })
    store.close()
    rmSync(root, { recursive: true })
  }
})
