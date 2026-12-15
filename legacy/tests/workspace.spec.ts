import { expect, test } from '@playwright/test'
import { AxeBuilder } from '@axe-core/playwright'
import { mkdir } from 'node:fs/promises'

const workspace = 'http://127.0.0.1:4174/workspace'
test('fixture locale in sola lettura, disconnessione e ritorno sulla stessa run', async ({
  page,
}, info) => {
  const failures: string[] = []
  await page.addInitScript(() => {
    document.addEventListener('securitypolicyviolation', (event) => {
      console.error('Policy violation: ' + event.violatedDirective)
    })
  })
  page.on('console', (message) => {
    if (message.text().startsWith('Policy violation:')) failures.push(message.text())
  })
  page.on('pageerror', (error) => failures.push(error.message))
  page.on('request', (req) => {
    if (req.method() !== 'GET' || !req.url().startsWith('http://127.0.0.1:4174/'))
      failures.push(req.method() + ' ' + req.resourceType())
  })
  await page.goto(workspace)
  const status = page.getByRole('status')
  await expect(status).toHaveText('Dati aggiornati')
  await expect(page.getByText(/Fixture sintetica/)).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Esportazione ordini in CSV' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Demo M0' })).toHaveAttribute('href', '/app')
  const runs = page.getByRole('region', { name: 'Run della fixture' })
  await expect(runs.getByRole('button')).toHaveCount(3)
  const paused = runs.getByRole('button', { name: /047/ })
  await paused.press('Enter')
  await expect(paused).toBeFocused()
  await expect(paused).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByText(/evitare un secondo invio/)).toBeVisible()
  await expect(page.getByText('Esito da riconciliare')).toBeVisible()
  const endpoint = '**/api/projects/atlas-demo'
  await page.route(endpoint, (route) => route.abort())
  const refresh = page.getByRole('button', { name: 'Aggiorna', exact: true })
  await refresh.press('Enter')
  await expect(status).toContainText('Connessione interrotta')
  const retry = page.getByRole('button', { name: 'Riprova' })
  await expect(retry).toBeFocused()
  await page.unroute(endpoint)
  await page.keyboard.press('Enter')
  await expect(status).toHaveText('Dati aggiornati')
  await expect(refresh).toBeFocused()
  await expect(paused).toHaveAttribute('aria-pressed', 'true')
  await page.context().clearCookies()
  await refresh.press('Enter')
  await expect(status).toContainText('Sessione scaduta')
  await expect(page.getByRole('button', { name: 'Riapri sessione' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(status).toHaveText('Dati aggiornati')
  await expect(refresh).toBeFocused()
  await expect(paused).toHaveAttribute('aria-pressed', 'true')
  const axe = async () => {
    const result = await new AxeBuilder({ page })
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
      .analyze()
    expect(result.violations.map((v) => [v.id, v.nodes.map((n) => n.target)])).toEqual([])
  }
  await axe()
  await page.getByRole('button', { name: 'Usa tema chiaro' }).click()
  await axe()
  for (const width of info.project.name === 'mobile' ? [320, 390, 700] : [841, 1024, 1440]) {
    await page.setViewportSize({ width, height: 844 })
    await expect
      .poll(() => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
      .toBe(true)
  }
  expect(failures).toEqual([])
})

test('una proiezione incompleta o di un altro progetto non sostituisce i dati visibili', async ({
  page,
}) => {
  await page.route('**/api/projects/atlas-demo', (route) =>
    route.fulfill({
      json: { source: 'synthetic-fixture', projectId: 'lumen-demo', runs: [], events: [] },
    }),
  )
  await page.goto(workspace)
  await expect(page.getByRole('status')).toHaveText('Connessione interrotta')
  await expect(page.getByText('Nessuna run registrata.')).toHaveCount(0)
  await page.unrouteAll()
  await page.getByRole('button', { name: 'Riprova' }).click()
  await expect(page.getByRole('status')).toHaveText('Dati aggiornati')
  await page.route('**/api/projects/atlas-demo', (route) => route.fulfill({ json: {} }))
  await page.getByRole('button', { name: 'Aggiorna', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('Ultimi dati disponibili')
  await expect(page.getByText('Registro eventi')).toBeVisible()
})
if (process.env.CAPTURE)
  test('catture della vista locale', async ({ page }, info) => {
    await page.goto(workspace)
    await expect(page.getByRole('status')).toHaveText('Dati aggiornati')
    await page.evaluate(() => document.fonts.ready)
    await mkdir('docs/evidence/m1', { recursive: true })
    await page.screenshot({
      path: 'docs/evidence/m1/workspace-' + info.project.name + '.png',
      fullPage: true,
      animations: 'disabled',
      scale: 'css',
    })
  })

test('una richiesta scaduta viene segnalata senza ricaricare la vista', async ({ page }) => {
  await page.clock.install()
  await page.goto(workspace)
  await expect(page.getByRole('status')).toHaveText('Dati aggiornati')
  await expect(page.getByText('In attesa di decisione')).toHaveCount(2)
  await page.clock.fastForward(16 * 60 * 1000)
  await expect(page.getByText('Richiesta scaduta', { exact: true })).toHaveCount(2)
  await expect(page.getByText(/rifiuta decisioni tardive/)).toBeVisible()
})
