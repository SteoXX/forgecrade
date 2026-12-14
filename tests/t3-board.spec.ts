import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import {
  existsSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  readFileSync,
  renameSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'

const destination = 'refs/forgecrade/private/invoice'
const scenarios = [
  'lost',
  'unknown',
  'mutated',
  'late',
  'preflight',
  'prepare',
  'cancel',
  'publisher',
  'postcommit',
  'expired',
  'empty',
  'truncated',
  'index',
  'replace',
  'postindex',
  'duplicate',
  'claimed',
] as const

for (const [index, scenario] of scenarios.entries()) {
  test('Invoice T3 da Dashboard con peer controllato · ' + scenario, async ({ page }, info) => {
    test.skip(info.project.name !== 'desktop' && scenario !== 'preflight')
    const root = mkdtempSync(join(tmpdir(), 'forgecrade-t3-browser-'))
    const port = 4191 + index + (info.project.name === 'desktop' ? 0 : 20)
    let child: ChildProcess | undefined
    const base = 'http://127.0.0.1:' + port
    async function start() {
      const running = spawn(
        process.execPath,
        ['apps/local/dist/tests/t3-board.js', root, String(port), scenario],
        { stdio: ['ignore', 'pipe', 'ignore'] },
      )
      child = running
      await Promise.race([
        once(running.stdout, 'data'),
        once(running, 'exit').then(() => {
          throw new Error('Fixture server exited before ready')
        }),
      ])
    }
    async function stop(signal: NodeJS.Signals) {
      if (!child || child.exitCode !== null || child.signalCode !== null) return
      const exited = once(child, 'exit')
      child.kill(signal)
      await exited
    }
    try {
      await start()
      await page.goto(base)
      await page.getByRole('link', { name: 'Beta locale' }).click()
      const status = page.locator('.inspector [aria-live="polite"]').first()
      await page.getByRole('button', { name: 'Avvia piano con Codex' }).press('Enter')
      await expect(status).toBeFocused()
      if (scenario === 'cancel') {
        await expect.poll(() => readdirSync(join(root, 'effects')).length).toBe(2)
        await page.getByRole('button', { name: 'Annulla piano' }).press('Enter')
        await expect(status).toHaveText('Piano annullato')
        expect(
          readdirSync(join(root, 'invoice', 't3-receipts')).filter((n) => n.endsWith('.cancel')),
        ).toHaveLength(1)
        expect(existsSync(join(root, 'commits.log'))).toBe(false)
        return
      }
      if (scenario === 'expired') {
        await expect(status).toContainText('Da riconciliare')
        expect(existsSync(join(root, 'submissions.log'))).toBe(false)
        expect(
          readdirSync(join(root, 'invoice', 't3-receipts')).some((n) => n.endsWith('.intent')),
        ).toBe(false)
        return
      }
      if (scenario === 'preflight' || scenario === 'prepare') {
        const reconcile = page.getByRole('button', { name: 'Riconcilia piano' })
        await expect(reconcile).toBeVisible()
        expect(readdirSync(join(root, 'effects'))).toHaveLength(0)
        await reconcile.press('Enter')
        await expect(status).toBeFocused()
      }
      if (['unknown', 'lost', 'empty', 'truncated'].includes(scenario)) {
        const effect = join(root, 'effects', 'controlled-tax-1.json')
        await expect.poll(() => existsSync(effect)).toBe(true)
        const receipts = join(root, 'invoice', 't3-receipts')
        expect(readdirSync(receipts).some((name) => name.endsWith('tax-1.receipt'))).toBe(false)
        await stop('SIGKILL')
        if (scenario === 'empty' || scenario === 'truncated') {
          const intent = readdirSync(receipts).find((n) => n.endsWith('tax-1.intent'))
          if (!intent) throw new Error('Missing durable intent')
          writeFileSync(
            join(receipts, intent.replace(/intent$/, 'receipt')),
            scenario === 'empty' ? '' : '{"output":',
            { flag: 'wx' },
          )
        }
        await start()
        await page.goto(base)
        await page.getByRole('link', { name: 'Beta locale' }).click()
      }
      const repo = join(root, 'invoice', 'repo')
      const observed = (name: string) =>
        readFileSync(join(root, name + '.log'), 'utf8')
          .trim()
          .split('\n')
          .sort()
      if (scenario === 'unknown' || scenario === 'duplicate' || scenario === 'claimed') {
        await expect(page.getByRole('button', { name: 'Riconcilia piano' })).toBeVisible()
        await page.getByRole('button', { name: 'Riconcilia piano' }).click()
        await expect(
          page.getByRole('button', { name: /Invoice Toy.*Da riconciliare/ }),
        ).toBeVisible()
        expect(readdirSync(join(root, 'effects'))).toHaveLength(2)
        expect(observed('submissions')).toEqual(['net-1', 'tax-1'])
        expect(
          execFileSync('git', ['-C', repo, 'for-each-ref', destination], { encoding: 'utf8' }),
        ).toBe('')
        await page.screenshot({ path: info.outputPath('pausa.png') })
        return
      }
      await page.getByRole('button', { name: 'Esamina richiesta' }).click()
      const dialog = page.getByRole('dialog', { name: 'Integra la fattura' })
      const fields = await dialog.locator('dt,dd').allTextContents()
      const candidate = fields[fields.indexOf('SHA candidato testato e revisionato') + 1]
      expect(candidate).toMatch(/^[a-f0-9]{40}$/)
      await dialog.getByRole('button', { name: 'Approva integrazione' }).click()
      if (['publisher', 'postcommit', 'replace', 'postindex'].includes(scenario)) {
        await expect.poll(() => child?.signalCode).toBe('SIGKILL')
        expect(readFileSync(join(root, 'invoice', 'publish.log'), 'utf8')).toBe(candidate)
        expect(
          execFileSync('git', ['-C', repo, 'rev-parse', destination], { encoding: 'utf8' }).trim(),
        ).toBe(candidate)
        const checkout = join(root, 'invoice', 'total-1')
        if (scenario === 'replace') {
          renameSync(checkout, checkout + '.saved')
          writeFileSync(checkout, 'replacement')
        }
        if (scenario === 'postindex')
          execFileSync('git', ['-C', checkout, 'update-index', '--chmod=+x', '--', 'total.txt'])
        await start()
        await page.goto(base)
        await page.getByRole('link', { name: 'Beta locale' }).click()
      }
      if (['postcommit', 'replace', 'postindex'].includes(scenario)) {
        if (scenario === 'replace')
          expect(readFileSync(join(root, 'invoice', 'total-1'), 'utf8')).toBe('replacement')
        await expect(status).toHaveText('Evidenza invalidata')
        expect(
          execFileSync('git', ['-C', repo, 'for-each-ref', destination], { encoding: 'utf8' }),
        ).toBe('')
      } else if (scenario === 'mutated' || scenario === 'late' || scenario === 'index') {
        await expect(page.getByText('Integrazione invalidata.', { exact: false })).toBeVisible()
        expect(JSON.parse(readFileSync(join(root, 'mutation.json'), 'utf8'))).toBe(candidate)
        expect(
          execFileSync('git', ['-C', repo, 'for-each-ref', destination], { encoding: 'utf8' }),
        ).toBe('')
      } else {
        await expect(page.getByText(/SHA integrato/)).toContainText(candidate ?? '')
        expect(
          execFileSync('git', ['-C', repo, 'rev-parse', destination], { encoding: 'utf8' }).trim(),
        ).toBe(candidate)
        expect(
          execFileSync('git', ['-C', repo, 'rev-list', '--all', '--count'], {
            encoding: 'utf8',
          }).trim(),
        ).toBe('5')
      }
      expect(readdirSync(join(root, 'effects'))).toHaveLength(4)
      expect(observed('submissions')).toEqual(['net-1', 'review', 'tax-1', 'total-1'])
      expect(observed('commits')).toEqual(['net', 'tax', 'total'])
      await page.screenshot({ path: info.outputPath(scenario + '.png') })
    } finally {
      await stop('SIGTERM')
      rmSync(root, { recursive: true })
    }
  })
}
