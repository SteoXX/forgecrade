import { AxeBuilder } from '@axe-core/playwright'
import { expect, test, type Page } from '@playwright/test'

async function holdDecision(tab: Page, choice: string, dropResponse: boolean) {
  await tab.evaluate((drop) => {
    const send = window.fetch
    window.fetch = async (...args) => {
      if (args[1]?.method !== 'POST') return send(...args)
      await new Promise<void>((resolve) => {
        window.addEventListener('release-review', () => resolve(), { once: true })
        document.documentElement.dataset.held = 'yes'
      })
      const result = await send(...args)
      if (!drop) return result
      if (result.ok) document.documentElement.dataset.lost = 'yes'
      throw new TypeError('Response lost')
    }
  }, dropResponse)
  const action = tab.getByRole('button', { name: choice, exact: true })
  await expect(action).toBeEnabled()
  await action.press('Enter')
  await expect(tab.locator('html')).toHaveAttribute('data-held', 'yes')
}

test('task isolato, SSE, revisione e risposta persa', async ({ page }, info) => {
  const mobile = info.project.name === 'mobile'
  const base = 'http://127.0.0.1:' + (mobile ? 4175 : 4174)
  const endpoint = base + '/api/tasks/atlas-toy/run-001'
  const errors: string[] = []
  page.on('pageerror', (error) => errors.push(error.message))
  await page.addInitScript(() => {
    document.addEventListener('securitypolicyviolation', (event) => {
      console.error('Policy violation: ' + event.violatedDirective)
    })
  })
  page.on('console', (message) => {
    if (message.text().startsWith('Policy violation:')) errors.push(message.text())
  })
  const stream = page.waitForResponse((r) => r.url() === endpoint + '/events' && r.status() === 200)
  await page.goto(base + '/beta#atlas')
  await page.getByRole('link', { name: 'Apri task Atlas' }).press('Enter')
  await stream
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const status = page.getByRole('status')
  await expect(button('Registra progetto')).toBeEnabled()
  await button('Registra progetto').press('Enter')
  await expect(button('Avvia task')).toBeEnabled()
  await button('Avvia task').press('Enter')
  await expect(status).toHaveText('In attesa di decisione')
  await expect(page.getByText('Test superato')).toBeVisible()
  await expect(page.locator('pre')).toContainText('+forgecrade · synthetic M2 fixture')
  await expect(page.getByRole('listitem')).toHaveCount(5)
  const hashes = await page.locator('.task-meta code').allTextContents()
  expect(hashes).toEqual([
    'factory/m2/task',
    expect.stringMatching(/^[a-f0-9]{40}$/),
    expect.stringMatching(/^[a-f0-9]{64}$/),
  ])
  if (mobile)
    await page.addInitScript(() => {
      window.EventSource = class extends EventSource {
        constructor(url: string | URL, init?: EventSourceInit) {
          super(url, init)
          window.addEventListener(
            'disconnect-stream',
            () => {
              this.close()
              this.dispatchEvent(new Event('error'))
            },
            { once: true },
          )
        }
      }
    })
  await page.getByRole('link', { name: 'Beta locale' }).press('Enter')
  await page.getByRole('button', { name: /Inbox/ }).press('Enter')
  await expect(page.getByRole('button', { name: /Atlas Toy/ })).toHaveAttribute(
    'aria-pressed',
    'true',
  )
  await expect(page.locator('pre')).toContainText('+forgecrade · synthetic M2 fixture')
  await page.getByRole('link', { name: 'Apri task Atlas' }).press('Enter')
  await page.reload()
  await expect(button('Approva risultato')).toBeEnabled()
  await expect(page.locator('.task-meta code')).toHaveText(hashes)
  for (const name of ['Usa tema chiaro', 'Usa tema scuro']) {
    const result = await new AxeBuilder({ page })
      .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
      .analyze()
    expect(result.violations.map((v) => [v.id, v.nodes.map((n) => n.target)])).toEqual([])
    await button(name).click()
  }
  for (const width of mobile ? [320, 600, 390] : [841, 1024, 1440]) {
    await page.setViewportSize({ width, height: mobile ? 844 : 900 })
    await expect
      .poll(() => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
      .toBe(true)
  }
  if (process.env.CAPTURE === '1')
    await page.screenshot({ path: info.outputPath('task-review.png'), fullPage: true })
  if (mobile) await page.setViewportSize({ width: 320, height: 568 })
  // Lose two responses to the same decision. Test focus with and without user navigation.
  const second = await page.context().newPage()
  await second.goto(base + '/task')
  const third = await page.context().newPage()
  await third.goto(base + '/task')
  const choice = mobile ? 'Rifiuta' : 'Approva risultato'
  const outcome = mobile ? 'Risultato rifiutato' : 'Risultato approvato'
  // Another tab only observes the decision over SSE.
  const observer = await page.context().newPage()
  await observer.goto(base + '/task')
  const observedAction = observer.getByRole('button', { name: choice, exact: true })
  await expect(observedAction).toBeEnabled()
  await observedAction.focus()
  await expect(observedAction).toBeFocused()
  const reader = await page.context().newPage()
  await reader.goto(base + '/task')
  await expect(reader.getByRole('button', { name: choice, exact: true })).toBeEnabled()
  const readerTheme = reader.getByRole('button', { name: 'Usa tema chiaro' })
  await readerTheme.focus()
  await holdDecision(page, choice, false)
  if (mobile) await page.evaluate(() => window.dispatchEvent(new Event('disconnect-stream')))
  await holdDecision(second, choice, true)
  await holdDecision(third, choice, true)
  const theme = second.getByRole('button', { name: 'Usa tema chiaro' })
  await theme.focus()
  await second.evaluate(() => window.dispatchEvent(new Event('release-review')))
  await expect(second.getByRole('status')).toHaveText('Conferma non disponibile')
  await expect(second.locator('html')).toHaveAttribute('data-lost', 'yes')
  await expect(theme).toBeFocused()
  const observedStatus = observer.getByRole('status')
  await expect(observedStatus).toHaveText(outcome)
  await expect(observedAction).toHaveCount(0)
  await expect(observedStatus).toBeFocused()
  await expect(observedStatus).toBeInViewport({ ratio: 1 })
  await observer.close()
  await expect(reader.getByRole('status')).toHaveText(outcome)
  await expect(readerTheme).toBeFocused()
  await reader.close()
  await third.evaluate(() => window.dispatchEvent(new Event('release-review')))
  const missing = third.getByRole('status')
  await expect(third.locator('html')).toHaveAttribute('data-lost', 'yes')
  await expect(missing).toHaveText('Conferma non disponibile')
  await expect(missing).toBeFocused()
  await expect(missing).toBeInViewport({ ratio: 1 })
  await third.close()
  await page.evaluate(() => window.dispatchEvent(new Event('release-review')))
  await expect(status).toHaveText(outcome)
  await expect(status).toBeFocused()
  await expect(status).toBeInViewport({ ratio: 1 })
  await expect(status).toHaveCSS('outline-style', 'solid')
  await expect(button('Approva risultato')).toHaveCount(0)
  await second.getByRole('button', { name: 'Riapri sessione' }).click()
  await expect(second.getByRole('status')).toHaveText(outcome)
  await expect(second.getByRole('listitem')).toHaveCount(6)
  await second.close()
  expect(errors).toEqual([])
})
