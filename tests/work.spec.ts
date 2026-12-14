import { spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { AxeBuilder } from '@axe-core/playwright'
import { expect, test } from '@playwright/test'
import { labelRepository, namespacesAvailable } from '../apps/local/dist/tests/project-fixture.js'

test('Profilo Testo · piano, correzione, gate, riavvio e ref', async ({ page }, info) => {
  test.setTimeout(80000)
  test.skip(!namespacesAvailable(), 'Requires Bubblewrap')
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-projects-'))
  const port = info.project.name === 'desktop' ? 4186 : 4187
  const base = 'http://127.0.0.1:' + port
  const errors: string[] = []
  const submissions: string[] = []
  page.on('pageerror', () => errors.push('page'))
  page.on('console', (message) => {
    if (message.type() === 'error' || message.type() === 'warning') errors.push(message.type())
  })
  page.on('request', (req) => {
    if (!req.url().startsWith(base + '/')) errors.push('external')
    if (req.method() === 'POST' && req.url().includes('/api/beta/projects/')) {
      const action: unknown = req.postDataJSON()?.action
      if (typeof action === 'string') submissions.push(action)
    }
  })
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
    const sample = labelRepository(join(root, 'projects'), 'Letters')
    const before = sample.snapshot()
    expect(sample.git('remote')).toBe('')
    await start()
    await open()
    await expect(panel.getByText('Nessun repository registrato.')).toBeVisible()
    await button('Scegli cartella Git').press('Enter')
    await expect(panel.getByLabel('Cartella Git')).toBeFocused()
    await panel.getByLabel('Cartella Git').fill('Nome non valido / cartella')
    await button('Registra progetto').press('Enter')
    await expect(panel.getByRole('alert')).toContainText('senza percorso')
    await expect(panel.getByLabel('Cartella Git')).toBeFocused()
    await register('Letters', 'test')
    await expect(panel.getByRole('heading', { name: 'Configurazione' })).toBeFocused()
    const compose = async (ambiguous: boolean) => {
      await panel
        .getByLabel('Richiesta originale')
        .fill('Uniforma le etichette della biblioteca in minuscolo.')
      await panel
        .getByLabel('Criteri di accettazione')
        .fill('Riduci gli spazi bianchi a uno, togli quelli esterni e usa solo lettere minuscole.')
      await button('Avvia richiesta').press('Enter')
      if (ambiguous) {
        await button('Proponi piano').press('Enter')
        await expect(detail).toContainText('Serve un chiarimento')
        await expect(detail).toContainText('Scegli una trasformazione')
        await expect(button('Avvia piano locale')).toHaveCount(0)
        await expect(button('Autorizza ed esegui test')).toHaveCount(0)
        await button('Rileggi progetti').press('Enter')
        await expect(panel).toContainText('Progetto aperto')
        await expect(button('Proponi piano')).toBeEnabled()
        await expect(detail).toContainText('Nessun worker avviato')
      }
      await detail.getByRole('combobox', { name: 'Spazi', exact: true }).selectOption('spaces')
      await detail.getByRole('combobox', { name: 'Lettere', exact: true }).selectOption('lower')
      await detail.getByLabel('Ingresso di esempio').fill('  PiAnO   BLU ')
      await detail.getByLabel('Risultato atteso').fill('piano blu')
      if (ambiguous) {
        await button('Proponi piano').press('Enter')
        await expect(detail).toContainText('Indica la coppia')
        await expect(button('Avvia piano locale')).toHaveCount(0)
        expect(sample.snapshot()).toEqual(before)
      }
      await detail.getByLabel('File ammessi').selectOption('label')
      await button('Proponi piano').press('Enter')
    }
    await compose(true)
    const work = detail.getByRole('region', { name: 'Piano di sviluppo' })
    await expect(work).toContainText('Piano proposto')
    await expect(work).toContainText('Dopo Minuscole e Test')
    await expect(button('Autorizza piano con Codex')).toHaveCount(0)
    await expect(work).toContainText('Planner v2')
    const second = await page.context().newPage()
    await second.goto(base)
    await second.getByRole('link', { name: 'Beta locale' }).click()
    await second.getByRole('button', { name: 'Progetti Git' }).press('Enter')
    const draft = second.getByLabel('Profilo di verifica')
    await draft.selectOption('build')
    await button('Avvia piano locale').press('Enter')
    const pause = button('Sospendi senza reinvio')
    await pause.focus()
    await expect(pause).toBeFocused()
    await expect(work).toContainText('Decisione richiesta', { timeout: 15000 })
    const gateStatus = work.getByRole('heading', { name: 'Decisione richiesta' })
    await expect(gateStatus).toBeFocused()
    await expect(gateStatus).toBeInViewport()
    await second.getByRole('button', { name: 'Rileggi progetti' }).press('Enter')
    await expect(second.getByRole('button', { name: 'Integra nella ref locale' })).toBeEnabled()
    await expect(second.getByRole('button', { name: 'Rifiuta integrazione' })).toBeEnabled()
    await expect(draft).toHaveValue('build')
    // Only the dashboard poll loses its session. The independent project endpoint stays healthy.
    const writes: string[] = []
    second.on('request', (req) => {
      if (req.method() === 'POST') writes.push(req.method())
    })
    const mobile = info.project.name === 'mobile'
    const otherButton = (name: string) => second.getByRole('button', { name, exact: true })
    if (mobile) await otherButton('Repository locali').press('Enter')
    await second.getByText('Ripristina una copia storica').press('Enter')
    if (mobile) await second.setViewportSize({ width: 320, height: 520 })
    await otherButton('Diff del candidato').press('Enter')
    const openDiff = second.getByRole('dialog')
    const closeDiff = openDiff.getByRole('button', { name: 'Chiudi diff' })
    await expect(closeDiff).toBeFocused()
    await openDiff.evaluate((dialog) => {
      dialog.scrollTop = dialog.scrollHeight
    })
    let session: 'offline' | 'online' | 'expired' = 'offline'
    await second.route(base + '/api/beta', (route) =>
      session === 'online'
        ? route.continue()
        : route.fulfill({ status: session === 'expired' ? 401 : 503 }),
    )
    await expect(second.getByText(/Dati non aggiornati · riconnessione/)).toBeAttached()
    await expect(openDiff.getByRole('status')).toContainText('Decisione sospesa')
    await expect(openDiff.getByRole('status')).toBeInViewport({ ratio: 1 })
    await expect(closeDiff).toBeInViewport({ ratio: 1 })
    await expect(closeDiff).toBeFocused()
    await second.keyboard.press('Escape')
    const blocked = async () => {
      for (const name of [
        'Integra nella ref locale',
        'Rifiuta integrazione',
        'Ripristina separatamente',
        'Registra progetto',
      ])
        await expect(otherButton(name)).toBeDisabled()
    }
    await blocked()
    session = 'online'
    await expect(second.getByText('Servizio connesso')).toBeVisible()
    await blocked()
    await otherButton('Rileggi progetti').press('Enter')
    await expect(otherButton('Integra nella ref locale')).toBeEnabled()
    await expect(draft).toHaveValue('build')
    session = 'expired'
    await expect(second.getByText('Sessione scaduta')).toBeVisible()
    await blocked()
    session = 'online'
    await otherButton('Riapri sessione').press('Enter')
    await expect(otherButton('Integra nella ref locale')).toBeEnabled()
    expect(writes).toEqual([])
    await second.close()
    await expect(work).toContainText('QA · Tentativo 1 · Requisito non soddisfatto')
    await expect(work).toContainText('Minuscole · Tentativo 2 · Commit verificato')
    await expect(work).toContainText('Review · Tentativo 1 · Approvato')
    const timeline = work.getByRole('region', { name: 'Cronologia del lavoro' })
    await expect(timeline.getByRole('listitem')).toHaveCount(7)
    await button('Verifiche').press('Enter')
    await expect(timeline.getByRole('listitem')).toHaveCount(3)
    const qa = timeline.locator('summary').filter({ hasText: 'QA · Tentativo 2' })
    await qa.press('Enter')
    await expect(timeline.getByText(/Exit 0/)).toBeVisible()
    await expect(qa).toBeFocused()
    await button('Tutti (7)').press('Enter')
    await button('Apri registro e audit').press('Enter')
    const audit = panel.locator('#project-audit')
    await expect(audit.locator('summary')).toBeFocused()
    await expect(audit.getByText('Piano autorizzato', { exact: true })).toHaveCount(1)
    await audit.locator('summary').press('Enter')
    const diff = button('Diff del candidato')
    await diff.press('Enter')
    const dialog = page.getByRole('dialog', { name: 'Modifiche del candidato' })
    await expect(dialog).toBeVisible()
    await expect(dialog.getByRole('button', { name: 'Chiudi diff' })).toBeFocused()
    await expect(work.locator('pre')).toContainText('+++ b/label.test.mjs')
    await expect(work.locator('pre')).toContainText('+++ b/label.mjs')
    for (const width of mobile ? [320, 390] : [768, 851, 1024, 1440]) {
      await page.setViewportSize({ width, height: 520 })
      await fits()
      expect(await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth + 1)).toBe(true)
      await expect(dialog.getByRole('button', { name: 'Chiudi diff' })).toBeInViewport()
    }
    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()
    await expect(diff).toBeFocused()
    await expect(diff).toBeInViewport()
    for (const width of mobile ? [320, 390] : [768, 851, 1024, 1100, 1440]) {
      await page.setViewportSize({ width, height: mobile ? 844 : 900 })
      await fits()
    }
    const demo = page.getByRole('link', { name: 'Demo', exact: true })
    await demo.focus()
    const original = await demo.elementHandle()
    for (const width of [941, 940, 941]) {
      await page.setViewportSize({ width, height: 844 })
      await expect(
        page.locator(
          width === 940 ? '.brand-tools + .board-nav' : '.board-controls + .brand-tools',
        ),
      ).toBeVisible()
      await expect(demo).toBeFocused()
      expect(await original.evaluate((link) => document.activeElement === link)).toBe(true)
    }
    await page.setViewportSize({ width: mobile ? 320 : 1440, height: 844 })
    const toggle = button('Repository locali')
    const reload = button('Rileggi progetti')
    const history = panel.getByLabel('Storico richieste')
    const theme = page.getByRole('button', { name: 'Usa tema chiaro' })
    const compact = page.getByRole('button', { name: 'Vista compatta' })
    const previous = mobile ? compact : theme
    await previous.focus()
    if (mobile) {
      await page.keyboard.press('Tab')
      await expect(toggle).toBeFocused()
      await expect(toggle).toHaveAttribute('aria-expanded', 'false')
      await page.keyboard.press('Enter')
      await expect(toggle).toHaveAttribute('aria-expanded', 'true')
    }
    const sequence = [
      reload,
      button('Letters'),
      panel.getByLabel('Cartella Git'),
      button('Registra progetto'),
      panel.getByText('Ripristina una copia storica'),
      history,
      button('Configurazione'),
      button('Nuova richiesta'),
      diff,
    ]
    let lastY = 0
    for (const target of sequence) {
      await page.keyboard.press('Tab')
      await expect(target).toBeFocused()
      await expect(target).toBeInViewport()
      if (mobile) {
        const y = await target.evaluate((el) => el.getBoundingClientRect().top + window.scrollY)
        expect(y).toBeGreaterThanOrEqual(lastY - 1)
        expect(y - lastY).toBeLessThan(844)
        lastY = y
      }
    }
    for (const target of [...sequence.slice(0, -1).reverse(), mobile ? toggle : previous]) {
      await page.keyboard.press('Shift+Tab')
      await expect(target).toBeFocused()
      await expect(target).toBeInViewport()
    }
    if (mobile) {
      await page.keyboard.press('Space')
      await expect(toggle).toBeFocused()
      await expect(toggle).toHaveAttribute('aria-expanded', 'false')
      await page.keyboard.press('Tab')
      await expect(reload).toBeFocused()
      await page.keyboard.press('Tab')
      await expect(history).toBeFocused()
      await page.keyboard.press('Shift+Tab')
      await expect(reload).toBeFocused()
      expect(await page.evaluate(() => window.scrollY)).toBeLessThan(400)
    }
    const candidate = await work
      .getByText(/SHA esaminato/)
      .locator('code')
      .textContent()
    const ref = await work
      .getByText(/Destinazione/)
      .locator('code')
      .textContent()
    if (!candidate || !ref) throw new Error('Missing gate')
    expect(sample.snapshot()).toEqual(before)
    const result = await new AxeBuilder({ page })
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
      .analyze()
    expect(result.violations.map((v) => v.id)).toEqual([])
    await page.getByRole('button', { name: 'Usa tema chiaro' }).press('Enter')
    const light = await new AxeBuilder({ page })
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
      .analyze()
    expect(light.violations.map((v) => [v.id, v.nodes.map((n) => n.target)])).toEqual([])
    // Cold restart. Leave the page before stopping its polling endpoint.
    const gateUrl = page.url()
    expect(new URL(gateUrl).hash).toBe('#projects')
    await page.goto('about:blank')
    await stop()
    await start()
    await page.goto(gateUrl)
    await expect(panel).toBeVisible()
    await expect(work).toContainText(candidate)
    await expect(timeline.getByRole('listitem')).toHaveCount(7)
    await button('Integra nella ref locale').press('Enter')
    await expect(work).toContainText('Integrato nella ref locale', { timeout: 10000 })
    await expect(work.getByRole('heading', { name: 'Integrato nella ref locale' })).toBeFocused()
    await expect(diff).toHaveCount(0)
    await expect(button('Integra nella ref locale')).toHaveCount(0)
    await button('Apri registro e audit').press('Enter')
    await expect(audit.getByText('Decisione registrata', { exact: true })).toHaveCount(1)
    await expect(audit.getByText('Piano autorizzato', { exact: true })).toHaveCount(1)
    expect(submissions.filter((action) => action === 'launch' || action === 'decide')).toEqual([
      'launch',
      'decide',
    ])
    expect(sample.git('rev-parse', ref)).toBe(candidate)
    expect(sample.git('rev-parse', 'HEAD')).toBe(sample.sha)
    expect(sample.snapshot().slice(1)).toEqual(before.slice(1))
    await fits()
    await button('Nuova richiesta').press('Enter')
    await expect(panel.getByLabel('Richiesta originale')).toBeFocused()
    await expect(panel.getByLabel('Richiesta originale')).toBeInViewport()
    await compose(false)
    await expect(button('Avvia piano locale')).toBeEnabled()
    await profile.selectOption('build')
    const launcher = await page.context().newPage()
    await launcher.goto(base)
    await launcher.getByRole('link', { name: 'Beta locale' }).click()
    await launcher.getByRole('button', { name: 'Progetti Git' }).press('Enter')
    await launcher.getByRole('button', { name: 'Avvia piano locale' }).press('Enter')
    await expect(launcher.getByRole('button', { name: 'Sospendi senza reinvio' })).toBeEnabled()
    await button('Rileggi progetti').press('Enter')
    await expect(button('Sospendi senza reinvio')).toBeEnabled()
    await expect(profile).toHaveValue('build')
    await button('Sospendi senza reinvio').press('Enter')
    await launcher.close()
    await expect(work).toContainText('Piano sospeso')
    await expect(work.getByRole('heading', { name: 'Piano sospeso' })).toBeFocused()
    await button('Rileggi progetti').press('Enter')
    await expect(work).toContainText('Pausa richiesta')
    await expect(button('Avvia piano locale')).toHaveCount(0)
    expect(sample.git('for-each-ref', '--format=%(refname)', 'refs/forgecrade')).toBe(ref)
    expect(errors).toEqual([])
  } finally {
    await stop()
    rmSync(root, { recursive: true, force: true })
  }
})
