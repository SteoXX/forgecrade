import { AxeBuilder } from '@axe-core/playwright'
import { expect, test } from '@playwright/test'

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
  await page.goto(base + '/task')
  await stream
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const status = page.getByRole('status')
  await button('Registra progetto').press('Enter')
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
  // Let Chrome send its own same-origin metadata. Drop only the confirmed response.
  await page.evaluate(() => {
    const send = window.fetch
    window.fetch = async (...args) => {
      const result = await send(...args)
      if (args[1]?.method === 'POST' && result.ok) {
        document.documentElement.dataset.lost = 'yes'
        throw new TypeError('Response lost')
      }
      return result
    }
  })
  await button(mobile ? 'Rifiuta' : 'Approva risultato').press('Enter')
  await expect(status).toHaveText('Conferma non disponibile')
  await expect(page.locator('html')).toHaveAttribute('data-lost', 'yes')
  await button('Riapri sessione').click()
  await expect(status).toHaveText(mobile ? 'Risultato rifiutato' : 'Risultato approvato')
  await expect(page.getByRole('listitem')).toHaveCount(6)
  await expect(button('Approva risultato')).toHaveCount(0)
  expect(errors).toEqual([])
})
