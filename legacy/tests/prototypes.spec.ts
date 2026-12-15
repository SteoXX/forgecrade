import { test, expect, type Locator, type Page } from '@playwright/test'
import { AxeBuilder } from '@axe-core/playwright'
import { mkdir } from 'node:fs/promises'

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true })
async function ready(page: Page) {
  await page.locator('h1').waitFor()
  await page.evaluate(async () => {
    await document.fonts.ready
    await Promise.all([...document.images].map((image) => image.decode()))
  })
}
async function inspect(page: Page) {
  await ready(page)
  const { violations } = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
    .analyze()
  expect
    .soft(violations.map((v) => [v.id, v.nodes.map((n) => [n.target, n.failureSummary])]))
    .toEqual([])
}
async function capture(page: Page, name: string, device: string) {
  const dir = 'docs/evidence/ui'
  await mkdir(dir, { recursive: true })
  await ready(page)
  await page.screenshot({
    path: dir + '/' + name + '-' + device + '.png',
    animations: 'disabled',
    scale: 'css',
  })
}
async function queue(page: Page) {
  if (await button(page, 'Apri navigazione').isVisible())
    await button(page, 'Apri navigazione').click()
  await page.getByRole('link', { name: /Coda 5/ }).click()
  await expect(page.getByRole('heading', { name: 'Coda' })).toBeVisible()
}

test('coda, run, log, artifact, sospensione e approvazione da tastiera', async ({ page }) => {
  await page.goto('/app')
  await ready(page)
  await queue(page)
  const link = page.getByRole('link', { name: /#048 Esportazione/ })
  await link.focus()
  await page.keyboard.press('Enter')
  await expect(page.locator('main')).toBeFocused()
  await expect(page.getByRole('heading', { name: 'Approvazione richiesta' })).toBeVisible()
  await button(page, 'Log').click()
  await expect(page.getByText('Sessione demo / #048')).toBeVisible()
  await button(page, 'Artifact 4').click()
  await button(page, 'test-report.txt').click()
  await expect(page.getByText(/Esito simulato/)).toBeVisible()
  await button(page, 'Timeline').click()
  const times = await page.locator('.timeline .mono').allTextContents()
  const review = button(page, 'Esamina richiesta')
  await review.focus()
  await page.keyboard.press('Enter')
  await expect(button(page, 'Sospendi')).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(review).toBeFocused()
  await page.keyboard.press('Enter')
  await button(page, 'Sospendi').click()
  await button(page, 'Riprendi revisione').click()
  await review.click()
  await expect(button(page, 'Sospendi')).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(button(page, 'Approva nella demo')).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('heading', { name: 'Modifica approvata' })).toBeVisible()
  await expect(review).toHaveCount(0)
  await expect(page.locator('.timeline .mono')).toHaveText(times)
  await page.getByRole('link', { name: 'Coda', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Coda' })).toBeVisible()
  await expect(link).toHaveCount(0)
  await expect(page.locator('a.run-row')).toHaveCount(4)
})

test('vuoto, errore e ripresa conservano lo stato della sessione', async ({ page }) => {
  await page.goto('/app')
  await button(page, 'Dati sintetici').click()
  await button(page, 'Mostra coda vuota').click()
  await expect(page.getByRole('heading', { name: 'Nessuna run' })).toBeVisible()
  await button(page, 'Ripristina dati demo').click()
  await button(page, 'Nuova run').click()
  const title = 'Controllo dei riferimenti'
  await page.getByLabel('Titolo della commessa').fill(title)
  await button(page, 'Aggiungi alla coda').click()
  await expect(page.getByRole('heading', { name: title })).toBeVisible()
  await button(page, 'Dati sintetici').click()
  await button(page, 'Simula disconnessione').click()
  await button(page, 'Riconnetti').click()
  await expect(page.getByText('Ripresa in corso…')).toBeVisible()
  await expect(page.getByText(/Connessione ripristinata/)).toBeVisible()
  await expect(page.locator('a.run-row').filter({ hasText: title })).toHaveCount(1)
  await page.getByLabel('Filtra per stato').selectOption('queued')
  await expect(page.locator('a.run-row')).toHaveCount(3)
  await page.keyboard.press('Control+k')
  await page.getByRole('textbox').fill('CSV')
  await page.getByRole('dialog').getByRole('link').click()
  await expect(page).toHaveURL(/#run-048$/)
})

test('linea di produzione, passaggio di ruolo, pausa e comando manuale', async ({ page }, info) => {
  await page.goto('/')
  await ready(page)
  if (info.project.name === 'mobile') {
    expect(
      await page.locator('picture img').evaluate((el) => (el as HTMLImageElement).currentSrc),
    ).toContain('factory-small.webp')
    await button(page, 'Menu').click()
    await expect(page.getByRole('link', { name: 'La factory' })).toBeFocused()
    await page.keyboard.press('Escape')
    await expect(button(page, 'Menu')).toBeFocused()
  }
  await page.keyboard.press('Control+Home')
  await button(page, 'Avvia la demo').focus()
  await page.keyboard.press('Enter')
  await expect(page.locator('#linea')).toBeFocused()
  await expect(button(page, '02 · Mostra fase Piano')).toHaveAttribute('aria-pressed', 'true', {
    timeout: 6500,
  })
  await button(page, 'Pausa').click()
  await button(page, '03 · Mostra fase Build').click()
  await expect(page.getByText(/Lo sviluppatore implementa/)).toBeVisible()
  await button(page, 'Verifica Revisore').click()
  await expect(page.getByText(/Il revisore controlla/)).toBeVisible()
  await button(page, 'Ricomincia').click()
  await expect(button(page, '01 · Mostra fase Brief')).toHaveAttribute('aria-pressed', 'true')
  await page.getByRole('link', { name: /Esplora la run/ }).click()
  await expect(page.getByRole('heading', { name: 'Esportazione ordini in CSV' })).toBeVisible()
})

test('contrasto, semantica e temi chiaro e scuro', async ({ page }) => {
  await page.goto('/')
  await inspect(page)
  await button(page, 'Usa tema scuro').click()
  await inspect(page)
  await page.goto('/app')
  await inspect(page)
  await button(page, 'Usa tema chiaro').click()
  await inspect(page)
  await page.getByRole('link', { name: 'Dettagli' }).click()
  await inspect(page)
  await button(page, 'Esamina richiesta').click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await inspect(page)
})

test('layout responsive, focus visibile, movimento ridotto e risorse locali', async ({
  page,
}, info) => {
  const remote: string[] = []
  const errors: string[] = []
  page.on('pageerror', (err) => errors.push(err.message))
  await page.route('**/*', (route) => {
    const url = new URL(route.request().url())
    if (url.origin === 'http://127.0.0.1:4173') return route.continue()
    remote.push(url.origin)
    return route.abort()
  })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  for (const path of ['/', '/app', '/app#run-048']) {
    await page.goto('about:blank')
    await page.goto(path)
    await ready(page)
    await page.keyboard.press('Tab')
    await expect(page.locator('.skip')).toBeFocused()
    expect(await page.locator('.skip').evaluate((el) => getComputedStyle(el).outlineStyle)).toBe(
      'solid',
    )
    if (path === '/') await button(page, 'Avvia la demo').click()
    for (const width of info.project.name === 'mobile'
      ? [320, 360, 390, 430, 700]
      : [720, 768, 801, 900, 1024, 1121, 1280, 1440]) {
      await page.setViewportSize({ width, height: 844 })
      const metrics = await page.evaluate(() => {
        const doc = document.documentElement
        return {
          overflow: doc.scrollWidth - doc.clientWidth,
          animations: document.getAnimations().length,
          clipped: [
            ...document.querySelectorAll(
              'h1,h2,.node,.run-row,button,a:not(.skip),.flow,.page-title,.pipe-head',
            ),
          ]
            .filter(
              (el) =>
                el.clientWidth > 0 &&
                (el.scrollWidth > el.clientWidth + 2 ||
                  el.getBoundingClientRect().right > doc.clientWidth + 1),
            )
            .map((el) => el.textContent?.slice(0, 40)),
        }
      })
      expect.soft(metrics, path + ' ' + width).toEqual({ overflow: 0, animations: 0, clipped: [] })
    }
  }
  expect(remote).toEqual([])
  expect(errors).toEqual([])
})

if (process.env.CAPTURE)
  test('catture dei prototipi', async ({ page }, info) => {
    const device = info.project.name
    await page.goto('/')
    await capture(page, 'landing', device)
    await button(page, '03 · Mostra fase Build').click()
    await page.locator('#linea').evaluate((el) => el.scrollIntoView({ block: 'end' }))
    await capture(page, 'process', device)
    await page.goto('/app')
    await capture(page, 'app', device)
    await queue(page)
    await capture(page, 'queue', device)
    await page.getByRole('link', { name: /#048 Esportazione/ }).click()
    await button(page, 'Esamina richiesta').waitFor()
    await capture(page, 'run', device)
    await button(page, 'Esamina richiesta').click()
    await expect(page.getByRole('dialog')).toBeVisible()
    await capture(page, 'approval', device)
    await button(page, 'Approva nella demo').click()
    await expect(page.getByRole('heading', { name: 'Modifica approvata' })).toBeVisible()
    await capture(page, 'approved', device)
    await button(page, 'Dati sintetici').click()
    await button(page, 'Mostra coda vuota').click()
    await page.getByRole('heading', { name: 'Nessuna run' }).waitFor()
    await capture(page, 'empty', device)
    await button(page, 'Dati sintetici').click()
    await button(page, 'Simula disconnessione').click()
    await button(page, 'Riconnetti').waitFor()
    await capture(page, 'error', device)
    await button(page, 'Riconnetti').click()
    await page.getByText('Ripresa in corso…').waitFor()
    await capture(page, 'recovery', device)
  })

test('creazione da una coda vuota e titolo lungo', async ({ page }) => {
  await page.goto('/app')
  await button(page, 'Dati sintetici').click()
  await button(page, 'Mostra coda vuota').click()
  const long = 'Modifica' + 'x'.repeat(60)
  for (const name of [long, 'Altra commessa']) {
    await button(page, 'Nuova run').click()
    await page.getByLabel('Titolo della commessa').fill(name)
    await button(page, 'Aggiungi alla coda').click()
    await expect(page.getByRole('heading', { name })).toBeVisible()
    await expect(page.locator('h1')).toBeInViewport()
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    ).toBe(true)
    await page.locator('.back').click()
    await expect(page.getByRole('heading', { name: 'Pipeline' })).toBeVisible()
  }
  await expect(page.locator('a.run-row')).toHaveCount(2)
  await expect(page.locator('a.run-row').filter({ hasText: long })).toHaveCount(1)
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(
    true,
  )
})

test('salta al contenuto senza perdere la route né aggiungere cronologia', async ({ page }) => {
  await page.goto('/app#queue')
  await ready(page)
  const skip = page.getByRole('link', { name: 'Vai al contenuto' })
  const main = page.getByRole('main')
  await page.keyboard.press('Tab')
  await expect(skip).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(main).toBeFocused()
  await expect(page).toHaveURL(/#queue$/)
  await page.keyboard.press('Tab')
  await expect(button(page, 'Nuova run')).toBeFocused()
  await page.getByRole('link', { name: /#048 Esportazione/ }).press('Enter')
  await expect(page).toHaveURL(/#run-048$/)
  const backToQueue = main.getByRole('link', { name: 'Coda', exact: true })
  await expect(backToQueue).toBeVisible()
  await skip.press('Enter')
  await expect(main).toBeFocused()
  await expect(page).toHaveURL(/#run-048$/)
  await page.keyboard.press('Tab')
  await expect(backToQueue).toBeFocused()
  await page.goBack()
  await expect(page).toHaveURL(/#queue$/)
  await expect(page.getByRole('heading', { name: 'Coda' })).toBeVisible()
  await page.goForward()
  await expect(page).toHaveURL(/#run-048$/)
  await page.reload()
  await expect(page.getByRole('heading', { name: 'Esportazione ordini in CSV' })).toBeVisible()
  await page.goto('/')
  await ready(page)
  await skip.press('Enter')
  await expect(main).toBeFocused()
  await expect(page).toHaveURL(/\/$/)
})

test('focus visibile dopo ogni decisione anche con viewport bassa', async ({ page }) => {
  async function expectVisibleFocus(target: Locator) {
    await expect(target).toBeFocused()
    await expect(target).toBeInViewport({ ratio: 1 })
    await expect(target).toHaveCSS('outline-style', 'solid')
  }
  await page.setViewportSize({ width: page.viewportSize()?.width ?? 390, height: 380 })
  await page.goto('/app#run-048')
  const review = button(page, 'Esamina richiesta')
  const resume = button(page, 'Riprendi revisione')
  const confirmation = page.getByRole('heading', { name: 'Modifica approvata' })
  await review.press('Enter')
  await expect(button(page, 'Sospendi')).toBeFocused()
  await page.keyboard.press('Enter')
  await expectVisibleFocus(resume)
  await page.keyboard.press('Enter')
  await expectVisibleFocus(review)
  await page.keyboard.press('Enter')
  await expect(button(page, 'Sospendi')).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(button(page, 'Approva nella demo')).toBeFocused()
  await page.keyboard.press('Enter')
  await expectVisibleFocus(confirmation)
})

test('run temporanea scaduta dopo reload con percorso di ritorno', async ({ page }) => {
  await page.goto('/app')
  await button(page, 'Nuova run').click()
  await page.getByLabel('Titolo della commessa').fill('Commessa temporanea')
  await button(page, 'Aggiungi alla coda').click()
  await expect(page).toHaveURL(/#run-049$/)
  await page.reload()
  const missing = page.getByRole('heading', { name: 'Run demo non più disponibile' })
  await expect(missing).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Nessuna run' })).toHaveCount(0)
  await page.getByRole('link', { name: 'Torna a Pipeline' }).press('Enter')
  await expect(page.getByRole('heading', { name: 'Pipeline' })).toBeVisible()
  await page.goto('/app#queue')
  await expect(page.getByRole('heading', { name: 'Coda' })).toBeVisible()
  await page.goto('/app#run-999')
  await expect(missing).toBeVisible()
  await page.getByRole('link', { name: 'Torna a Coda' }).click()
  await expect(page).toHaveURL(/#queue$/)
})
