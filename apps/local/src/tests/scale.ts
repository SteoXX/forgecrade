// Manual, single-pair qualification. Offline unless explicitly requested on a TTY.
import assert from 'node:assert/strict'
import { spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  writeFileSync,
} from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { createInterface } from 'node:readline/promises'
import { chromium, expect } from '@playwright/test'
import {
  browserPath,
  inspectEngine,
  probeLoopback,
  probeSandbox,
} from '../../../../scripts/engine.mjs'
import { catalogBase, catalogTree, verifyCatalogGraph } from '../work-git.js'
import { git, goal, seed, verifyCatalog, confirmTurns } from './catalog.js'
import { suiteId } from './catalog-check.js'
import { solo } from './catalog-solo.js'

const origin = 'http://127.0.0.1:4317'
let phase = 'setup'
const live = process.argv[2] === '--live-pair'
const read = (root: string, file: string) => JSON.parse(readFileSync(join(root, file), 'utf8'))

function evidence(root: string, repo: string, sha: string, ids: string[]) {
  const tasks = ['trim', 'examples', 'upper', 'qa', 'review']
  const rows = tasks.map((name) => {
    const a = read(root, name + '.start')
    const result = read(root, name + '.end')
    assert.equal(a.task, name)
    assert.equal(
      result.verdict,
      name === 'review' ? 'approved' : name === 'qa' ? 'passed' : 'written',
    )
    assert.equal(!!result.from, live && name !== 'qa')
    if (name !== 'qa' && name !== 'review')
      assert.equal(git(repo, 'rev-parse', result.commit + '^'), a.input)
    return { ...a, ...result }
  })
  assert.deepEqual(rows.map((a) => a.id).sort(), [...ids].sort())
  assert.equal(new Set(ids).size, 5)
  const [trim, examples, upper, qa, review] = rows
  assert.equal(trim.input, catalogBase)
  assert.equal(examples.input, catalogBase)
  assert.equal(upper.input, trim.commit)
  assert.deepEqual(
    git(repo, 'show', '-s', '--format=%P', sha).split(' ').sort(),
    [upper.commit, examples.commit].sort(),
  )
  for (const a of [qa, review]) {
    assert.equal(a.input, sha)
    assert.equal(a.commit, sha)
  }
  assert.deepEqual(qa.checks, { independent: 0, generated: 0 })
  assert.equal(git(repo, 'rev-parse', 'main'), catalogBase)
  assert.equal(git(repo, 'remote'), '')
  if (live) confirmTurns(dirname(repo), 4)
  const paths = git(repo, 'worktree', 'list', '--porcelain')
    .split('\n')
    .filter((line) => line.startsWith('worktree '))
    .map((line) => line.slice(9))
  assert.equal(new Set(paths).size, 6)
  for (const path of paths) verifyCatalog(path)
  const overlapMs =
    Math.min(trim.to ?? trim.end, examples.to ?? examples.end) -
    Math.max(trim.from ?? trim.start, examples.from ?? examples.start)
  assert.ok(overlapMs > 0)
  const score = read(root, 'score')
  assert.deepEqual(score, { pass: 12, total: 12, regression: true, build: true, suiteId })
  const turnMs = rows.filter((a) => a.from).map((a) => a.to - a.from)
  return { overlapMs, turnMs, attempts: ids.length, ...score }
}

async function authorize(sha: string) {
  const tty = createInterface({ input: process.stdin, output: process.stdout })
  try {
    const reply = await tty.question(
      'Verifica diff e prove. Per approvare solo la ref locale digita lo SHA completo\n',
      { signal: AbortSignal.timeout(300000) },
    )
    assert.equal(reply, sha)
  } finally {
    tty.close()
  }
}
async function forge(root: string) {
  const home = join(root, 'profile')
  mkdirSync(home)
  mkdirSync(join(root, 'projects'))
  const { base, tree, repo, intact } = seed(join(root, 'projects', 'Library'))
  assert.equal(base, catalogBase)
  assert.equal(tree, catalogTree)
  const env = {
    PATH: '/usr/bin:/bin',
    HOME: home,
    LANG: 'C.UTF-8',
    GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_GLOBAL: '/dev/null',
    GIT_TERMINAL_PROMPT: '0',
  }
  let child: ChildProcess | undefined
  async function start() {
    const service = spawn(
      process.execPath,
      ['apps/local/dist/tests/catalog-board.js', root, live ? 'live' : 'peer'],
      {
        env: {
          ...env,
          ...(live && {
            FORGECRADE_T3_BINARY: process.env.FORGECRADE_T3_BINARY,
            FORGECRADE_CODEX_BINARY: process.env.FORGECRADE_CODEX_BINARY,
            FORGECRADE_CODEX_AUTH: join(homedir(), '.codex/auth.json'),
          }),
        },
        stdio: ['ignore', 'ignore', 'ignore', 'ipc'],
      },
    )
    child = service
    await new Promise<void>((ready, fail) => {
      const timer = setTimeout(() => fail(new Error('timeout')), 20000)
      const stop = () => {
        clearTimeout(timer)
        fail(new Error('startup'))
      }
      service.once('error', stop)
      service.once('exit', stop)
      service.once('message', (message) => {
        clearTimeout(timer)
        if (message === 'ready') ready()
        else stop()
      })
    })
  }
  async function stop() {
    if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return
    const exited = once(child, 'exit')
    child.kill('SIGTERM')
    const timer = setTimeout(() => child?.kill('SIGKILL'), 15000)
    try {
      assert.equal((await exited)[0], 0)
    } finally {
      clearTimeout(timer)
    }
  }
  const refs = () =>
    git(repo, 'for-each-ref', '--format=%(objectname) %(refname)', 'refs/forgecrade')
  const browser = await chromium.launch({ executablePath: browserPath(), env })
  try {
    phase = 'loopback'
    await start()
    const page = await browser.newPage({
      locale: 'it-IT',
      viewport: { width: 1440, height: 940 },
      reducedMotion: 'reduce',
      serviceWorkers: 'block',
    })
    page.setDefaultTimeout(15000)
    const writes: string[] = []
    let errors = 0
    page.on('pageerror', () => errors++)
    page.on('request', (req) => {
      if (!req.url().startsWith(origin + '/')) errors++
      if (req.method() === 'POST') writes.push(req.postDataJSON().action ?? 'register')
    })
    await page.goto(origin)
    await page.getByRole('link', { name: 'Beta locale' }).click()
    await page.getByRole('button', { name: 'Progetti Git' }).press('Enter')
    const panel = page.getByRole('region', { name: 'Progetti Git' })
    const button = (name: string) => panel.getByRole('button', { name, exact: true })
    const detail = panel.getByRole('region', { name: 'Dettaglio richiesta' })
    const work = panel.getByRole('region', { name: 'Piano di sviluppo' })
    phase = 'registration'
    await expect(panel).toContainText('Nessun repository registrato.')
    await panel.getByLabel('Cartella Git').fill('Library')
    await button('Registra progetto').press('Enter')
    await panel.getByLabel('Profilo di verifica').selectOption('test')
    await button('Salva profilo').press('Enter')
    await expect(panel.getByRole('status')).toContainText('Profilo configurato')
    phase = 'request'
    await panel.getByLabel('Richiesta originale').fill(goal.request)
    await panel.getByLabel('Criteri di accettazione').fill(goal.criterion)
    await panel.getByLabel('Budget per un comando').selectOption('15')
    await button('Avvia richiesta').press('Enter')
    await expect(panel).toContainText(base)
    phase = 'compose'
    await detail.getByRole('combobox', { name: 'Spazi', exact: true }).selectOption('trim')
    await detail.getByRole('combobox', { name: 'Lettere', exact: true }).selectOption('upper')
    await detail.getByLabel('Ingresso di esempio').fill(goal.input)
    await detail.getByLabel('Risultato atteso').fill(goal.expected)
    await detail.getByLabel('File ammessi').selectOption('index')
    await button('Proponi piano').press('Enter')
    await expect(work).toContainText('Piano proposto')
    if (live) await work.getByText('Provider reale · T3 / Codex').click()
    phase = 'execution'
    const started = performance.now()
    await button(live ? 'Autorizza piano con Codex' : 'Avvia piano locale').press('Enter')
    const status = work.locator('#work-state')
    await expect(status).toHaveText(/Decisione richiesta|Piano sospeso/, {
      timeout: live ? 560000 : 40000,
    })
    const gateMs = Math.round(performance.now() - started)
    if ((await status.textContent())?.includes('sospeso')) {
      phase = 'paused'
      throw new Error('Stopped')
    }
    phase = 'review'
    const ids = () =>
      work.locator('.timeline li .attempt-info p:first-child code').allTextContents()
    const attempts = await ids()
    await expect(work).toContainText('QA · Tentativo 1 · Test superati')
    await expect(work).toContainText('Review · Tentativo 1 · Approvato')
    const sha =
      (await work
        .getByText(/SHA esaminato/)
        .locator('code')
        .textContent()) ?? ''
    assert.match(sha, /^[a-f0-9]{40}$/)
    const ref =
      (await work
        .getByText(/Destinazione/)
        .locator('code')
        .textContent()) ?? ''
    assert.match(ref, /^refs\/forgecrade\/private\/work\/[a-f0-9-]{36}$/)
    const run = ref.split('/').at(-1)
    assert.ok(run)
    const internal = join(root, 'workflows', run, 'repo')
    const result = evidence(root, internal, sha, attempts)
    await button('Diff del candidato').press('Enter')
    const dialog = page.getByRole('dialog')
    await expect(dialog).toContainText(sha)
    for (const file of ['index.mjs', 'index.test.mjs'])
      await expect(dialog).toContainText('+++ b/' + file)
    await page.keyboard.press('Escape')
    intact()
    assert.equal(refs(), '')
    phase = 'approval'
    const metrics = {
      arm: live ? 'forge-live' : 'forge-peer',
      base,
      candidate: sha,
      gateMs,
      ...result,
    }
    if (live) {
      console.log(JSON.stringify(metrics))
      await authorize(sha)
    }
    writeFileSync(join(root, 'approved'), sha, { flag: 'wx' })
    phase = 'response-loss'
    await page.evaluate((candidate) => {
      const send = window.fetch
      window.fetch = async (...args) => {
        const response = await send(...args)
        const options = args[1]
        if (options?.method === 'POST' && typeof options.body === 'string') {
          const body = JSON.parse(options.body)
          if (body.action === 'decide' && body.gate.candidate === candidate && response.ok) {
            document.documentElement.dataset.lost = candidate
            throw new TypeError('Response lost')
          }
        }
        return response
      }
    }, sha)
    const decision = performance.now()
    await button('Integra nella ref locale').press('Enter')
    await expect(panel.getByRole('alert')).toContainText('Esito non confermato', { timeout: 15000 })
    await expect(page.locator('html')).toHaveAttribute('data-lost', sha)
    const dropped = 1
    await expect.poll(refs, { timeout: 15000 }).toBe(sha + ' ' + ref)
    const decisionMs = Math.round(performance.now() - decision)
    phase = 'restart'
    await page.goto('about:blank')
    await stop()
    await start()
    await page.goto(origin + '/beta#projects')
    await expect(work).toContainText('Integrato nella ref locale', { timeout: 15000 })
    await expect(button('Integra nella ref locale')).toHaveCount(0)
    await button('Apri registro e audit').press('Enter')
    const audit = panel.locator('#project-audit')
    for (const name of ['Decisione registrata', 'Piano autorizzato'])
      await expect(audit.getByText(name, { exact: true })).toHaveCount(1)
    assert.deepEqual(await ids(), attempts)
    assert.deepEqual(writes, ['register', 'configure', 'start', 'compose', 'launch', 'decide'])
    assert.equal(errors, 0)
    await page.goto('about:blank')
    await stop()
    assert.deepEqual(evidence(root, internal, sha, attempts), result)
    assert.equal(refs(), sha + ' ' + ref)
    assert.equal(git(repo, 'reflog', 'show', '--format=%H', ref), sha)
    await verifyCatalogGraph(repo, sha)
    return {
      ...metrics,
      decisionMs,
      restartMs: Math.round(performance.now() - decision) - decisionMs,
      dropped,
      deliveries: 1,
    }
  } finally {
    try {
      await browser.close()
    } finally {
      try {
        await stop()
      } finally {
        intact()
      }
    }
  }
}

async function main() {
  process.umask(0o077)
  assert.equal(process.argv.length, 3)
  assert.ok(
    process.argv[2] === '--offline' || (live && process.stdin.isTTY && !existsSync('.forgecrade')),
  )
  assert.ok(!process.env.FORGECRADE_PROJECT_ROOT && !process.env.FORGECRADE_CODEX_AUTH)
  inspectEngine(live)
  probeSandbox()
  await probeLoopback()
  mkdirSync('.forgecrade', { recursive: true })
  const root = mkdtempSync(resolve('.forgecrade/scale-'))
  assert.deepEqual(readdirSync(root), [])
  const result = await forge(root)
  console.log(JSON.stringify(result))
  phase = 'single'
  const other = await solo(join(root, 'single'), live)
  console.log(JSON.stringify(other))
  assert.ok(other.pass === other.total && other.regression)
}
main().catch(() => {
  console.error('Catalog qualification stopped at ' + phase)
  process.exitCode = 1
})
