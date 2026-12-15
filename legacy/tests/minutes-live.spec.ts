import { test, expect } from '@playwright/test'

test('Minutes · implementazione e review reali dalla Dashboard', async ({ page }, info) => {
  const phase = process.env.FORGECRADE_MINUTES_LIVE
  test.skip(!['start', 'approve'].includes(phase ?? '') || info.project.name !== 'desktop')
  test.setTimeout(360000)
  await page.goto('http://127.0.0.1:4317/')
  await page.getByRole('link', { name: 'Beta locale' }).click()
  const panel = page.getByRole('region', { name: 'Minutes' })
  const action = (name: string) => panel.getByRole('button', { name })
  if (phase === 'start') {
    await action('Crea e registra Minutes').click()
    await action('Avvia Minutes con Codex').click()
    await expect(panel.getByRole('status')).toHaveText(/In attesa|riconciliare|non superata/, {
      timeout: 330000,
    })
  }
  await expect(panel.getByRole('status')).toHaveText('In attesa di approvazione')
  await panel.getByText('Diff del modulo e del test').click()
  await expect(panel.locator('pre')).toContainText('diff --git a/format.test.mjs')
  await expect(panel.getByText(/Exit 0/)).toBeVisible()
  const sha = await panel
    .getByText(/SHA candidato/)
    .locator('code')
    .textContent()
  expect(sha).toMatch(/^[a-f0-9]{40}$/)
  await expect(panel.getByText(/Review indipendente/)).toContainText(sha ?? '')
  await panel.screenshot({ path: info.outputPath('minutes.png') })
  if (phase === 'approve') {
    expect(sha).toBe(process.env.FORGECRADE_MINUTES_SHA)
    await action('Approva consegna locale').click()
    await expect(panel.getByRole('status')).toHaveText('Consegnato nella ref locale')
  }
})
