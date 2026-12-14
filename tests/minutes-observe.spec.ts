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
