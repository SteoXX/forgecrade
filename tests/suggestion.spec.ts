import { spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { AxeBuilder } from '@axe-core/playwright'
import { expect, test } from '@playwright/test'
import { textRepository, namespacesAvailable } from '../apps/local/dist/tests/project-fixture.js'

test('Planner · suggerimento, digest, riavvio e decisione da altra scheda', async ({
  page,
}, info) => {
  test.setTimeout(55000)
  test.skip(!namespacesAvailable(), 'Requires Bubblewrap')
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-projects-'))
  const port = info.project.name === 'desktop' ? 4188 : 4189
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
    const sample = textRepository(join(root, 'projects'), 'Books')
    const before = sample.snapshot()
    await start()
    await open()
    await register('Books', 'test')
    const ask = async (text: string, criterion = '"  LuNa  BLU " → "luna  blu"') => {
      await panel.getByLabel('Richiesta originale').fill(text)
      await panel.getByLabel('Criteri di accettazione').fill(criterion)
      await button('Avvia richiesta').press('Enter')
      await expect(button('Suggerisci con peer locale')).toBeDisabled()
      await detail.getByRole('checkbox', { name: /Autorizzo la lettura/ }).check()
      await button('Suggerisci con peer locale').press('Enter')
    }
    for (const [request, issue, criterion] of [
      [
        'Togli gli spazi esterni e le lettere.',
        'Operazione non univoca',
        '"  Luna  Blu " → "Luna  Blu"',
      ],
      ['Compatta solo gli spazi interni.', 'Operazione non univoca', '"  Luna  Blu " → "Luna Blu"'],
      ['Sistema il testo.', 'Operazione non univoca'],
      ['Ordina i titoli per anno.', 'fuori dal profilo'],
    ] as const) {
      await ask(request, criterion)
      await expect(detail).toContainText(issue)
      await expect(button('Suggerisci con peer locale')).toHaveCount(0)
      await expect(button('Avvia piano locale')).toHaveCount(0)
      await expect(button('Autorizza ed esegui test')).toHaveCount(0)
      expect(sample.snapshot()).toEqual(before)
      await button('Nuova richiesta').press('Enter')
    }
    await ask('Togli gli spazi esterni e compatta quelli interni.', '"  Luna  Blu " → "Luna Blu"')
    await expect(detail).toContainText('Elimina quelli esterni e riduce ogni sequenza interna')
    await expect(button('Avvia piano locale')).toBeDisabled()
    await fits()
    await button('Nuova richiesta').press('Enter')
    await ask(
      'Per le etichette della biblioteca togli gli spazi esterni e converti il testo in minuscolo.',
    )
    const work = detail.getByRole('region', { name: 'Piano di sviluppo' })
    await expect(work).toContainText('Solo spazi esterni')
    await expect(work).toContainText('Minuscole')
    const digest = await work
      .getByText(/Digest della proposta/)
      .locator('code')
      .textContent()
    if (!digest) throw new Error('Missing digest')
    expect(digest).toMatch(/^[a-f0-9]{64}$/)
    await fits()
    const result = await new AxeBuilder({ page })
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
      .analyze()
    expect(result.violations.map((v) => v.id)).toEqual([])
    await stop()
    await start()
    await open()
    await expect(work).toContainText(digest)
    await expect(button('Avvia piano locale')).toBeDisabled()
    await work.getByRole('checkbox', { name: /Confermo operazioni/ }).press('Space')
    await button('Avvia piano locale').press('Enter')
    await expect(button('Sospendi senza reinvio')).toBeEnabled()
    const history = panel.getByLabel('Storico richieste')
    await history.focus()
    await expect(work).toContainText('Decisione richiesta', { timeout: 12000 })
    await expect(history).toBeFocused()
    const other = await page.context().newPage()
    await other.goto(base)
    await other.getByRole('link', { name: 'Beta locale' }).click()
    await other.getByRole('button', { name: 'Progetti Git' }).press('Enter')
    if (info.project.name === 'desktop') {
      await button('Diff del candidato').press('Enter')
      await expect(page.getByRole('dialog')).toBeVisible()
    } else await button('Integra nella ref locale').focus()
    await other.getByRole('button', { name: 'Rifiuta integrazione' }).press('Enter')
    const status = work.getByRole('heading', { name: 'Integrazione rifiutata' })
    await expect(status).toBeFocused({ timeout: 9500 })
    await expect(status).toBeInViewport()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await other.close()
    await fits()
    expect(sample.snapshot()).toEqual(before)
  } finally {
    await stop()
    rmSync(root, { recursive: true, force: true })
  }
})
