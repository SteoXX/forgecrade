import { spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, rmSync, readFileSync, unlinkSync, existsSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { snapshot } from '../apps/local/dist/archive.js'
import { expect, test } from '@playwright/test'
import { textRepository } from '../apps/local/dist/tests/project-fixture.js'

test('Recupero · limiti, annullamento, arresto improvviso e copie separate', async ({
  page,
}, info) => {
  test.setTimeout(55000)

  const root = mkdtempSync(join(tmpdir(), 'forgecrade-projects-'))
  const port = info.project.name === 'desktop' ? 4192 : 4193
  const base = 'http://127.0.0.1:' + port
  let child: ChildProcess | undefined
  async function start() {
    const running = spawn(
      process.execPath,
      ['apps/local/dist/tests/project-board.js', root, String(port), 'controlled'],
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
  async function stop(force = false) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return
    const exit = once(child, 'exit')
    child.kill(force ? 'SIGKILL' : 'SIGTERM')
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
    const starts = () =>
      existsSync(join(root, 'peer.log'))
        ? readFileSync(join(root, 'peer.log'), 'utf8').trim().split('\n').length
        : 0
    for (const [text, criterion, result] of [
      ['Converti il testo in minuscolo.', '"Blu" → "blu"', 'Limite di frequenza'],
      ['Converti il testo in maiuscolo.', '"Blu" → "BLU"', 'Quota esaurita'],
    ] as const) {
      await ask(text, criterion)
      await expect(detail).toContainText(result)
      const expected = result === 'Quota esaurita' ? 2 : 1
      expect(starts()).toBe(expected)
      await stop()
      await start()
      await open()
      await expect(detail).toContainText(result)
      await expect(button('Suggerisci con peer locale')).toHaveCount(0)
      await expect(button('Avvia piano locale')).toHaveCount(0)
      expect(starts()).toBe(expected)
      expect(sample.snapshot()).toEqual(before)
      await button('Nuova richiesta').press('Enter')
    }
    await ask('Togli gli spazi esterni.', '" blu " → "blu"')
    await expect.poll(starts).toBe(3)
    await expect(button('Annulla tentativo')).toBeEnabled()
    await button('Annulla tentativo').press('Enter')
    await expect(detail).toContainText('Tentativo annullato')
    await button('Nuova richiesta').press('Enter')
    await ask('Togli gli spazi esterni.', '" Alba " → "Alba"')
    await expect.poll(starts).toBe(4)
    await stop(true)
    await start()
    await open()
    await expect(detail).toContainText('Esito incerto')
    await expect(button('Annulla tentativo')).toHaveCount(0)
    await expect(button('Suggerisci con peer locale')).toHaveCount(0)
    await stop()
    const good = snapshot(root),
      broken = snapshot(root)
    unlinkSync(join(root, 'snapshots', broken.digest, 'records.json'))
    await start()
    await open()
    if (info.project.name === 'mobile') await button('Repository locali').press('Enter')
    await panel.getByText('Ripristina una copia storica').press('Enter')
    const field = panel.getByLabel('Impronta SHA-256 del backup')
    await field.fill(good.digest)
    await button('Ripristina separatamente').press('Enter')
    await expect(panel).toContainText('Copia storica verificata')
    await expect(panel).toContainText('Da verificare manualmente 4')
    await fits()
    await field.fill(broken.digest)
    await button('Ripristina separatamente').press('Enter')
    await expect(panel).toContainText('Ripristino rifiutato')
    await expect(detail).toContainText('Esito incerto')
    expect(starts()).toBe(4)
    expect(sample.snapshot()).toEqual(before)
  } finally {
    await stop()
    rmSync(root, { recursive: true, force: true })
  }
})
