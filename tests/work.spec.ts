import { spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { AxeBuilder } from '@axe-core/playwright'
import { expect, test } from '@playwright/test'
import { labelRepository, namespacesAvailable } from '../apps/local/dist/tests/project-fixture.js'

test('Profilo Testo · piano, correzione, gate, riavvio e ref', async ({ page }, info) => {
  test.skip(!namespacesAvailable(), 'Requires Bubblewrap')
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-projects-'))
  const port = info.project.name === 'desktop' ? 4186 : 4187
  const base = 'http://127.0.0.1:' + port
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
    await register('Letters', 'test')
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
    await expect(work).toContainText('Decisione richiesta', { timeout: 15000 })
    await second.getByRole('button', { name: 'Rileggi progetti' }).press('Enter')
    await expect(second.getByRole('button', { name: 'Integra nella ref locale' })).toBeEnabled()
    await expect(second.getByRole('button', { name: 'Rifiuta integrazione' })).toBeEnabled()
    await expect(draft).toHaveValue('build')
    await second.close()
    await expect(work).toContainText('QA · Tentativo 1 · Requisito non soddisfatto')
    await expect(work).toContainText('Minuscole · Tentativo 2 · Commit verificato')
    await expect(work).toContainText('Review · Tentativo 1 · Approvato')
    await work.getByText('Diff del candidato').press('Enter')
    await expect(work.locator('pre')).toContainText('+++ b/label.test.mjs')
    await expect(work.locator('pre')).toContainText('+++ b/label.mjs')
    await fits()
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
    await stop()
    await start()
    await open()
    await expect(work).toContainText(candidate)
    await button('Integra nella ref locale').press('Enter')
    await expect(work).toContainText('Integrato nella ref locale', { timeout: 10000 })
    expect(sample.git('rev-parse', ref)).toBe(candidate)
    expect(sample.git('rev-parse', 'HEAD')).toBe(sample.sha)
    expect(sample.snapshot().slice(1)).toEqual(before.slice(1))
    await fits()
    await button('Nuova richiesta').press('Enter')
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
    await button('Rileggi progetti').press('Enter')
    await expect(work).toContainText('Pausa richiesta')
    await expect(button('Avvia piano locale')).toHaveCount(0)
    expect(sample.git('for-each-ref', '--format=%(refname)', 'refs/forgecrade')).toBe(ref)
  } finally {
    await stop()
    rmSync(root, { recursive: true, force: true })
  }
})
