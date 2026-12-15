import { AxeBuilder } from '@axe-core/playwright'
import { expect, test } from '@playwright/test'

test('beta locale · catture, registro e decisione vincolata', async ({ page }, info) => {
  const mobile = info.project.name === 'mobile'
  const base = 'http://127.0.0.1:' + (mobile ? 4175 : 4174)
  const errors: string[] = []
  page.on('pageerror', (error) => errors.push(error.message))
  page.on('request', (req) => {
    if (!req.url().startsWith(base + '/')) errors.push(req.resourceType())
  })
  const capture = async (name: string) => {
    if (process.env.CAPTURE === '1')
      await page.screenshot({
        path: 'docs/evidence/m5/' + info.project.name + '-' + name + '.png',
        fullPage: name !== 'decisione',
      })
  }
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const audit = async () => {
    const result = await new AxeBuilder({ page })
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
      .analyze()
    expect(result.violations.map((v) => [v.id, v.nodes.map((n) => n.target)])).toEqual([])
  }
  const fits = async () =>
    expect
      .poll(() => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
      .toBe(true)
  if (mobile) await page.setViewportSize({ width: 320, height: 844 })
  await page.goto(base)
  await page.getByRole('link', { name: 'Beta locale' }).waitFor()
  await page.evaluate(() => document.fonts.ready)
  await fits()
  expect(
    await page.locator('header .brand').evaluate((el) => el.scrollWidth - el.clientWidth),
  ).toBeLessThanOrEqual(2)
  if (mobile) await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('link', { name: 'Beta locale' }).press('Enter')
  await expect(page.getByRole('status')).toContainText('Connesso')
  await page.getByRole('button', { name: /Invoice Toy/ }).press('Enter')
  await expect(page.getByText('Verificato', { exact: true })).toHaveCount(4)
  await capture('piano')
  await audit()
  await button('Usa tema chiaro').click()
  await audit()
  await button('Vista compatta').press('Enter')
  await expect(button('Vista compatta')).toHaveAttribute('aria-pressed', 'true')
  await button('Diff e test').press('Enter')
  await expect(page.getByText(/Calcolo fallito/)).toHaveCount(1)
  await expect(page.locator('pre').filter({ hasText: '−21' })).toContainText('+22')
  for (const width of mobile ? [320, 480, 600, 390] : [768, 850, 851, 1024, 1440]) {
    await page.setViewportSize({ width, height: mobile ? 844 : 900 })
    await fits()
  }
  await capture('diff')
  await button('Usa tema scuro').click()
  await button('Log').press('Enter')
  await expect(page.getByText('Integrazione richiesta')).toBeVisible()
  await page.route('**/api/beta', (route) => route.abort())
  await expect(page.getByRole('status')).toContainText('riconnessione')
  await expect(button('Esamina richiesta')).toBeDisabled()
  await expect(button('Log')).toBeFocused()
  await page.unroute('**/api/beta')
  await expect(page.getByRole('status')).toContainText('Connesso')
  await expect(button('Log')).toBeFocused()
  await capture('registro')
  await page.getByRole('button', { name: /Inbox/ }).press('Enter')
  const review = button('Esamina richiesta')
  await review.press('Enter')
  const dialog = page.getByRole('dialog')
  await expect(dialog).toContainText('refs/forgecrade/private/invoice')
  await expect(button('Chiudi')).toBeFocused()
  await audit()
  await capture('decisione')
  await page.keyboard.press('Escape')
  await expect(review).toBeFocused()
  // Two other sessions are still looking at the same open request.
  const watcher = await page.context().newPage()
  const competing = await page.context().newPage()
  await Promise.all([watcher, competing].map((tab) => tab.goto(base + '/beta#invoice')))
  const watchedInbox = watcher.getByRole('button', { name: /Inbox/ })
  await watchedInbox.press('Enter')
  const watchedAction = watcher.getByRole('button', {
    name: mobile ? /Invoice Toy/ : /Esamina richiesta/,
  })
  await watchedAction.focus()
  await expect(watchedAction).toBeFocused()
  let release = () => {}
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  await competing.route('**/api/beta', async (route) => {
    if (route.request().method() === 'POST') await held
    await route.continue()
  })
  await competing.getByRole('button', { name: 'Esamina richiesta' }).press('Enter')
  const sent = competing.waitForRequest((request) => request.method() === 'POST')
  await competing
    .getByRole('button', { name: mobile ? 'Approva integrazione' : 'Rifiuta' })
    .press('Enter')
  await sent
  await page.bringToFront()
  if (mobile) await page.setViewportSize({ width: 320, height: 380 })
  await review.press('Enter')
  await page.keyboard.press('Tab')
  await expect(button('Rifiuta')).toBeFocused()
  if (!mobile) await page.keyboard.press('Tab')
  const submit = button(mobile ? 'Rifiuta' : 'Approva integrazione')
  await expect(submit).toBeFocused()
  await expect(submit).toBeInViewport({ ratio: 1 })
  await fits()
  let writes = 0
  page.on('request', (request) => {
    if (request.method() === 'POST') writes++
  })
  if (mobile)
    await page.evaluate(() => {
      const send = window.fetch
      window.fetch = async (...args) => {
        const response = await send(...args)
        if (args[1]?.method === 'POST' && response.ok) throw new TypeError('Response lost')
        return response
      }
    })
  await page.keyboard.press('Enter')
  const status = page.locator('.inspector [aria-live]')
  if (mobile) {
    await expect(status).toContainText('Esito non confermato')
    await expect(status).toBeFocused()
    await button('Riapri sessione').press('Enter')
  }
  await expect(status).toHaveText(mobile ? 'Integrazione rifiutata' : 'Fattura integrata')
  if (!mobile) await expect(status).toBeFocused()
  await expect(review).toHaveCount(0)
  await page.reload()
  await expect(status).toHaveText(mobile ? 'Integrazione rifiutata' : 'Fattura integrata')
  expect(writes).toBe(1)
  release()
  await expect(competing.getByRole('alert')).toContainText('Richiesta in conflitto')
  await expect(competing.locator('.inspector [aria-live]')).toHaveText(
    mobile ? 'Integrazione rifiutata' : 'Fattura integrata',
  )
  await competing.close()
  await watcher.bringToFront()
  await expect(watchedAction).toHaveCount(0)
  await expect(mobile ? watchedInbox : watcher.locator('.inspector [aria-live]')).toBeFocused()
  await watcher.close()
  await page.context().clearCookies()
  await button('Aggiorna').press('Enter')
  await expect(page.getByRole('status')).toContainText('Sessione scaduta')
  await button('Riapri sessione').press('Enter')
  await expect(page.getByRole('status')).toContainText('Connesso')
  expect(errors).toEqual([])
})
