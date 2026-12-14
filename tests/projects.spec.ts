import { spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, rmSync, renameSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { AxeBuilder } from '@axe-core/playwright'
import { expect, test } from '@playwright/test'
import { repository, namespacesAvailable } from '../apps/local/dist/tests/project-fixture.js'

function board(root: string, port: number) {
  let child: ChildProcess | undefined
  async function start() {
    const running = spawn(
      process.execPath,
      ['apps/local/dist/tests/project-board.js', root, String(port)],
      { stdio: ['ignore', 'pipe', 'ignore'] },
    )
    child = running
    await Promise.race([
      once(running.stdout, 'data'),
      once(running, 'exit').then(() => {
        throw new Error('Fixture unavailable')
      }),
    ])
  }
  async function stop() {
    if (!child || child.exitCode !== null || child.signalCode !== null) return
    const exit = once(child, 'exit')
    child.kill('SIGTERM')
    await exit
  }
  return { start, stop }
}

test('Progetti Git · registrazione, chiarimenti, permessi e riavvio', async ({ page }, info) => {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-projects-'))
  const port = info.project.name === 'desktop' ? 4176 : 4177
  const base = 'http://127.0.0.1:' + port
  const { start, stop } = board(root, port)
  const panel = page.getByRole('region', { name: 'Progetti Git' })
  const button = (name: string) => panel.getByRole('button', { name, exact: true })
  const detail = panel.getByRole('region', { name: 'Dettaglio richiesta' })
  const profile = panel.getByLabel('Profilo di verifica')
  async function open() {
    await page.goto(base)
    await page.getByRole('link', { name: 'Beta locale' }).click()
    await page.getByRole('button', { name: 'Progetti Git' }).press('Enter')
    await expect(panel).toBeVisible()
  }
  async function register(name: string, kind: string) {
    await panel.getByLabel('Cartella Git').fill(name)
    await button('Registra progetto').press('Enter')
    await expect(panel.getByRole('heading', { name, exact: true })).toBeVisible()
    await profile.selectOption(kind)
    await button('Salva profilo').press('Enter')
    await expect(panel.getByRole('status')).toContainText('Profilo configurato')
  }
  async function fits() {
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  }
  try {
    const a = repository(join(root, 'projects'), 'Testo')
    const b = repository(join(root, 'projects'), 'Indice')
    const before = [a.snapshot(), b.snapshot()]
    expect(a.git('remote') + b.git('remote')).toBe('')
    expect(a.sha).not.toEqual(b.sha)
    await start()
    await open()
    await register('Testo', 'test')
    await panel.getByLabel('Branch di base').selectOption('release')
    await panel
      .getByLabel('Richiesta originale')
      .fill('  Formatta il titolo.\nMantieni gli accenti.  ')
    await panel.getByLabel('Priorità').selectOption('high')
    await panel.getByLabel('Budget per un comando').selectOption('10')
    await button('Avvia richiesta').press('Enter')
    await expect(detail).toContainText('Serve un chiarimento')
    await expect(detail).toContainText('release · Alta · 10 s')
    await expect(detail).toContainText(a.sha)
    await expect(button('Autorizza ed esegui test')).toHaveCount(0)
    await fits()
    const result = await new AxeBuilder({ page })
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
      .analyze()
    expect(result.violations.map((v) => [v.id, v.nodes.map((n) => n.target)])).toEqual([])
    await detail
      .getByRole('textbox', { name: 'Chiarimento' })
      .fill('Elimina solo gli spazi esterni.')
    await button('Registra chiarimento').press('Enter')
    await expect(button('Autorizza ed esegui test')).toBeEnabled()
    if (info.project.name === 'mobile') await button('Repository locali').press('Enter')
    await register('Indice', 'build')
    await panel.getByLabel('Richiesta originale').fill('Genera un indice.')
    await panel.getByLabel('Criteri di accettazione').fill('Una riga per voce.')
    await button('Avvia richiesta').press('Enter')
    await expect(detail).toContainText(b.sha)
    await expect(detail).not.toContainText('accenti')
    await expect(button('Autorizza ed esegui build')).toBeEnabled()
    await stop()
    await start()
    await open()
    await expect(detail).toContainText('Genera un indice.')
    await expect(detail).toContainText('main · Normale · 5 s')
    await expect(button('Autorizza ed esegui build')).toBeEnabled()
    if (info.project.name === 'mobile') await button('Repository locali').press('Enter')
    await button('Testo').press('Enter')
    await expect(detail).toContainText('Elimina solo gli spazi esterni.')
    await expect(detail).not.toContainText('indice')
    await expect(detail.locator('.verbatim').first()).toHaveJSProperty(
      'textContent',
      '  Formatta il titolo.\nMantieni gli accenti.  ',
    )
    if (namespacesAvailable()) {
      await button('Autorizza ed esegui test').press('Enter')
      await expect(detail).toContainText('Controllo base superato')
      await expect(detail).toContainText('Exit 0')
    }
    await panel.getByText('Ripristino del profilo').press('Enter')
    await button('Ripristina solo Testo').press('Enter')
    await expect(profile).toHaveValue('intake')
    await expect(detail).toContainText(a.sha)
    await expect(button('Autorizza ed esegui test')).toHaveCount(0)
    await button('Indice').press('Enter')
    await expect(profile).toHaveValue('build')
    await expect(detail).toContainText(b.sha)
    await expect(button('Autorizza ed esegui build')).toBeEnabled()
    await panel.getByText(/Registro del progetto/).press('Enter')
    await expect(panel.getByRole('list')).not.toContainText('autorizzato')
    await expect(panel.getByRole('list')).not.toContainText('ripristinato')
    await fits()
    const moved = join(root, 'away')
    renameSync(a.repo, moved)
    await button('Testo').press('Enter')
    await expect(panel.getByRole('alert')).toContainText('non disponibile')
    await expect(detail).toHaveCount(0)
    await expect(button('Registra progetto')).toBeEnabled()
    await expect(button('Testo')).toHaveAttribute('aria-pressed', 'true')
    renameSync(moved, a.repo)
    await button('Rileggi progetti').press('Enter')
    await expect(detail).toContainText(a.sha)
    await button('Indice').press('Enter')
    await expect(profile).toHaveValue('build')
    const second = await page.context().newPage()
    await second.goto(base)
    await second.getByRole('link', { name: 'Beta locale' }).click()
    await second.getByRole('button', { name: 'Progetti Git' }).press('Enter')
    const other = second.getByRole('region', { name: 'Progetti Git' })
    await expect(other.getByLabel('Profilo di verifica')).toHaveValue('build')
    await other.getByText('Ripristino del profilo').press('Enter')
    await other.getByRole('button', { name: 'Ripristina solo Indice' }).press('Enter')
    await expect(other.getByLabel('Profilo di verifica')).toHaveValue('intake')
    await button('Rileggi progetti').press('Enter')
    await expect(profile).toHaveValue('intake')
    await expect(button('Salva profilo')).toBeDisabled()
    await profile.selectOption('test')
    await other.getByLabel('Profilo di verifica').selectOption('build')
    await other.getByRole('button', { name: 'Salva profilo' }).press('Enter')
    await expect(other.getByRole('status')).toContainText('Profilo configurato')
    await second.close()
    await button('Rileggi progetti').press('Enter')
    await expect(panel.getByText(/Attivo · node build/)).toBeVisible()
    await expect(profile).toHaveValue('test')
    await expect(button('Salva profilo')).toBeEnabled()
    expect([a.snapshot(), b.snapshot()]).toEqual(before)
  } finally {
    await stop()
    rmSync(root, { recursive: true, force: true })
  }
})

test('Registro · la riconnessione richiede una nuova lettura riuscita', async ({ page }, info) => {
  test.setTimeout(50000)
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-registry-'))
  const port = info.project.name === 'desktop' ? 4176 : 4177
  const { start, stop } = board(root, port)
  const base = 'http://127.0.0.1:' + port
  const dashboard = base + '/api/beta'
  const catalog = dashboard + '/projects'
  const panel = page.getByRole('region', { name: 'Progetti Git' })
  const button = (name: string) => panel.getByRole('button', { name, exact: true })
  const register = button('Registra progetto')
  const restore = button('Ripristina separatamente')
  const reload = button('Rileggi progetti')
  let reads = 0
  let writes = 0
  page.on('request', (request) => {
    if (request.method() === 'POST') writes++
    if (request.method() === 'GET' && request.url() === catalog) reads++
  })
  async function locked() {
    await expect(register).toBeDisabled()
    await expect(restore).toBeDisabled()
  }
  let disconnected = false
  async function reconnect() {
    const before = reads
    disconnected = true
    await expect(page.getByText(/Dati non aggiornati · riconnessione/)).toBeVisible()
    await locked()
    disconnected = false
    await expect(page.getByText('Servizio connesso')).toBeVisible()
    await locked()
    expect(reads).toBe(before)
  }
  try {
    const sample = repository(join(root, 'projects'), 'Letture')
    const before = sample.snapshot()
    await start()
    await page.route(dashboard, (route) =>
      disconnected ? route.fulfill({ status: 503 }) : route.continue(),
    )
    await page.goto(base + '/beta#projects')
    await expect(register).toBeEnabled()
    await panel.getByText('Ripristina una copia storica').press('Enter')
    await panel.getByLabel('Cartella Git').fill('Assente')
    await register.press('Enter')
    await expect(panel.getByRole('alert')).toContainText('Verifica il nome')
    await expect(register).toBeEnabled()
    await reconnect()
    // A failed catalog read must not release either write, even for a normally recoverable error.
    await page.route(
      catalog,
      (route) => route.fulfill({ status: 503, json: { code: 'registration_failed' } }),
      { times: 1 },
    )
    await reload.press('Enter')
    await expect(reload).toBeEnabled()
    await locked()
    await expect(panel.getByRole('alert')).toContainText('Verifica il nome')
    expect(writes).toBe(1)
    await reload.press('Enter')
    await expect(register).toBeEnabled()
    await expect(restore).toBeEnabled()
    await panel.getByLabel('Cartella Git').fill('Letture')
    await register.press('Enter')
    await expect(panel.getByRole('heading', { name: 'Letture', exact: true })).toBeVisible()
    if (info.project.name === 'mobile') await button('Repository locali').press('Enter')
    const moved = join(root, 'away')
    renameSync(sample.repo, moved)
    await button('Letture').press('Enter')
    await expect(panel.getByRole('alert')).toContainText('non disponibile')
    await expect(restore).toBeEnabled()
    renameSync(moved, sample.repo)
    await reconnect()
    // Hold a valid read across a second disconnection, then return it to the old caller.
    let release!: () => void
    const held = new Promise<void>((resolve) => {
      release = resolve
    })
    let hold = true
    await page.route(catalog, async (route) => {
      if (!hold) return route.continue()
      hold = false
      const response = await route.fetch()
      expect(response.ok()).toBe(true)
      await held
      await route.fulfill({ response })
    })
    const requested = page.waitForRequest(catalog)
    await reload.press('Enter')
    await requested
    try {
      await reconnect()
    } finally {
      release()
    }
    await expect(reload).toBeEnabled()
    await locked()
    await expect(panel.getByLabel('Profilo di verifica')).toHaveCount(0)
    await reload.press('Enter')
    await expect(register).toBeEnabled()
    await expect(restore).toBeEnabled()
    await expect(panel.getByRole('heading', { name: 'Letture', exact: true })).toBeVisible()
    expect(writes).toBe(2)
    expect(sample.snapshot()).toEqual(before)
  } finally {
    await stop()
    rmSync(root, { recursive: true, force: true })
  }
})
