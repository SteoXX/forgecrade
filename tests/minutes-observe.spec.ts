import { expect, test } from '@playwright/test'

test('Minutes · verifica osservativa da tastiera con risposta sintetica', async ({
  page,
}, info) => {
  const base = 'http://127.0.0.1:' + (info.project.name === 'mobile' ? 4175 : 4174)
  const project = { run: crypto.randomUUID(), base: 'a'.repeat(40) }
  const candidate = 'b'.repeat(40)
  const commands: unknown[] = []
  const implementation = {
    projectId: 'test',
    threadId: 'one',
    runId: 'one',
    worktree: 'one',
    inputSha: project.base,
    startedAt: 1,
    completedAt: 2,
  }
  const minutes = {
    status: 'uncertain',
    project,
    evidence: { implementation, candidate, exit: 0, output: '# pass 1', diff: 'format.test.mjs' },
    reviewer: {
      ...implementation,
      inputSha: candidate,
      threadId: 'two',
      runId: 'two',
      worktree: 'two',
    },
  }
  await page.route('**/api/beta', async (route) => {
    if (route.request().method() === 'POST') commands.push(route.request().postDataJSON())
    const response = await route.fetch({ method: 'GET', postData: '' })
    await route.fulfill({ response, json: { ...(await response.json()), minutes } })
  })
  await page.goto(base)
  await page.getByRole('link', { name: 'Beta locale' }).press('Enter')
  const panel = page.getByRole('region', { name: 'Minutes' })
  const verify = panel.getByRole('button', { name: 'Verifica consegna' })
  await expect(panel.getByText(/SHA candidato/)).toContainText(candidate)
  await expect(panel.getByRole('button')).toHaveCount(1)
  await verify.press('Enter')
  await expect(verify).toBeEnabled()
  await expect(panel.getByRole('status')).toBeFocused()
  await expect(panel.getByRole('status')).toContainText('Consegna da verificare')
  await page.keyboard.press('Tab')
  await expect(verify).toBeFocused()
  expect(commands).toEqual([{ minutes: { ...project, action: 'observe', candidate } }])
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
})

test('Minutes · revisione sospesa conserva il diff e ritira i comandi', async ({ page }, info) => {
  const base = 'http://127.0.0.1:' + (info.project.name === 'mobile' ? 4175 : 4174)
  const project = { run: crypto.randomUUID(), base: 'a'.repeat(40) }
  const candidate = 'b'.repeat(40)
  const implementation = {
    projectId: 'test',
    threadId: 'one',
    runId: 'one',
    worktree: 'one',
    inputSha: project.base,
    startedAt: 1,
    completedAt: 2,
  }
  const evidence = {
    implementation,
    candidate,
    exit: 0,
    output: '# pass 1',
    diff: Array.from({ length: 160 }, (_, i) => '+ format.test.mjs ' + i).join('\n'),
  }
  const reviewer = {
    ...implementation,
    inputSha: candidate,
    threadId: 'two',
    runId: 'two',
    worktree: 'two',
  }
  const gate = {
    ...project,
    candidate,
    expiresAt: Date.now() + 60000,
    destination: 'refs/forgecrade/private/minutes',
  }
  let status = 'review'
  await page.route('**/api/beta', async (route) => {
    const response = await route.fetch()
    const minutes = {
      project,
      evidence,
      reviewer,
      status,
      ...(status === 'review' && { gate }),
      ...(status === 'failed' && { reason: 'TESTS' }),
    }
    await route.fulfill({ response, json: { ...(await response.json()), minutes } })
  })
  await page.goto(base)
  await page.getByRole('link', { name: 'Beta locale' }).click()
  const panel = page.getByRole('region', { name: 'Minutes' })
  const approve = panel.getByRole('button', { name: 'Approva consegna locale' })
  const label = panel.getByRole('status')
  const summary = panel.getByText('Diff del modulo e del test')
  async function focusGate() {
    await approve.focus()
    await approve.evaluate((el) => el.scrollIntoView({ block: 'start', behavior: 'instant' }))
    await expect(approve).toBeFocused()
    await expect(approve).toBeInViewport()
    await expect(label).not.toBeInViewport()
  }
  await expect(approve).toBeEnabled()
  await summary.press('Enter')
  await summary.evaluate((el) => el.scrollIntoView({ block: 'start', behavior: 'instant' }))
  await expect(summary).toBeFocused()
  await expect(label).not.toBeInViewport()
  const position = await page.evaluate(() => window.scrollY)
  gate.expiresAt = Date.now() - 1
  await expect(approve).toBeDisabled()
  await expect(summary).toBeFocused()
  expect(await page.evaluate(() => window.scrollY)).toBe(position)
  status = 'invalidated'
  await expect(approve).toHaveCount(0)
  await expect(summary).toBeFocused()
  expect(await page.evaluate(() => window.scrollY)).toBe(position)
  status = 'review'
  gate.expiresAt = Date.now() + 60000
  await expect(approve).toBeEnabled()
  await focusGate()
  gate.expiresAt = Date.now() - 1
  await expect(panel.getByRole('button', { name: 'Approva consegna locale' })).toBeDisabled()
  await expect(panel.getByRole('status')).toContainText('Approvazione scaduta')
  await expect(label).toBeFocused()
  await expect(label).toBeInViewport({ ratio: 1 })
  gate.expiresAt = Date.now() + 60000
  await expect(panel.getByRole('button', { name: 'Approva consegna locale' })).toBeEnabled()
  await focusGate()
  status = 'invalidated'
  await expect(panel.getByRole('status')).toContainText('Approvazione sospesa')
  await expect(label).toBeFocused()
  await expect(label).toBeInViewport({ ratio: 1 })
  await expect(panel.getByRole('button')).toHaveCount(0)
  await expect(panel.locator('pre')).toHaveText(evidence.diff)
  await expect(panel.getByText(/SHA candidato/)).toContainText(candidate)
  status = 'failed'
  await expect(panel.getByText(/Veto del reviewer/)).toContainText('TESTS')
  await expect(panel.getByRole('button')).toHaveCount(0)
})
