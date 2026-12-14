// Explicit, offline release qualification. No provider selector or input repository.
import assert from 'node:assert/strict'
import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { cpSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { tmpdir } from 'node:os'
import { browserPath, probeLoopback } from '../../../../scripts/engine.mjs'
import { chromium, expect } from '@playwright/test'
import { pilotBase, pilotBranch } from '../pilot-base.js'
import { checkPilotHistory } from './pilot-history.js'
import { cases, criterion, score, seedText, type ReleaseCase } from './release-fixture.js'

const pilot = process.argv[2] === '--pilot'
const origin = 'http://127.0.0.1:4317'
let phase = 'setup'
async function qualify(example: ReleaseCase, repair: boolean) {
  const dispatches: string[] = []
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-release-'))
  const build = join(root, 'build')
  const home = join(root, 'profile')
  const state = join(build, '.forgecrade', pilot ? 'pilot' : '.')
  const projects = join(pilot ? state : root, 'projects')
  const name = pilot ? 'Pilot' : example.name
  const repo = join(projects, name)
  const env = {
    PATH: '/usr/bin:/bin',
    HOME: home,
    LANG: 'C.UTF-8',
    GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_GLOBAL: '/dev/null',
    GIT_TERMINAL_PROMPT: '0',
    ...(!pilot && { FORGECRADE_PROJECT_ROOT: projects }),
    RELEASE_TEST_DISAGREEMENT: repair ? '1' : '0',
  }
  const cli = 'apps/local/dist/cli.js'
  const command = (...args: string[]) =>
    execFileSync(process.execPath, [cli, ...args], {
      cwd: build,
      env,
      encoding: 'utf8',
      timeout: 30000,
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim()
  let child: ChildProcess | undefined
  let browser: Awaited<ReturnType<typeof chromium.launch>> | undefined
  async function stop() {
    if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return
    const exited = once(child, 'exit')
    child.kill('SIGTERM')
    const timer = setTimeout(() => child?.kill('SIGKILL'), 10000)
    try {
      const [code] = await exited
      assert.equal(code, 0)
    } finally {
      clearTimeout(timer)
    }
  }
  async function start(drain = false) {
    phase = 'loopback'
    const service = spawn(
      process.execPath,
      pilot
        ? [...(drain ? ['--import', './apps/local/dist/tests/pilot-drain.js'] : []), cli, 'pilot']
        : ['--import', './apps/local/dist/tests/release-peer.js', 'scripts/desktop.mjs'],
      {
        cwd: build,
        env,
        stdio: ['ignore', 'pipe', 'ignore', 'ipc'],
      },
    )
    service.on('message', (value) => dispatches.push(String(value)))
    child = service
    await new Promise<void>((ready, fail) => {
      const timer = setTimeout(() => fail(new Error('timeout')), 25000)
      service.once('error', () => {
        clearTimeout(timer)
        fail(new Error('start'))
      })
      service.once('exit', () => {
        clearTimeout(timer)
        fail(new Error('exit'))
      })
      let banner = ''
      service.stdout?.on('data', (data) => {
        banner = (banner + data).slice(-4096)
        if (banner.includes(origin + '/beta')) {
          clearTimeout(timer)
          ready()
        }
      })
    })
  }
  try {
    phase = 'copy'
    mkdirSync(home)
    if (!pilot) mkdirSync(projects)
    for (const entry of [
      'dist',
      'apps/local/dist',
      'apps/local/package.json',
      'scripts/publish-invoice.py',
      'scripts/engine.mjs',
      'scripts/desktop.mjs',
    ]) {
      cpSync(resolve(entry), join(build, entry), { recursive: true })
    }
    symlinkSync(resolve('apps/local/node_modules'), join(build, 'apps/local/node_modules'), 'dir')
    if (pilot) {
      phase = 'pilot initialization'
      assert.equal(JSON.parse(command('pilot-init')).base, pilotBase)
      assert.throws(() => command('pilot-init'))
    }
    const { base, git, snapshot } = seedText(repo, pilot)
    writeFileSync(join(repo, 'index.mjs'), '// draft\n')
    writeFileSync(join(repo, 'notes.txt'), 'notes\n', { flag: 'wx' })
    const before = snapshot()
    phase = 'migration'
    for (let i = 0; !pilot && i < 2; i++) {
      const output = execFileSync(process.execPath, [cli, 'migrate'], {
        cwd: build,
        env,
        encoding: 'utf8',
        timeout: 15000,
        stdio: ['ignore', 'pipe', 'pipe'],
      })
      assert.equal(output.trim(), 'SQLite schema v5')
    }
    await start()
    phase = 'browser'
    browser = await chromium.launch({ executablePath: browserPath(), env })
    const page = await browser.newPage({
      locale: 'it-IT',
      viewport: { width: 1440, height: 940 },
      reducedMotion: 'reduce',
      serviceWorkers: 'block',
    })
    page.setDefaultTimeout(15000)
    const writes: string[] = []
    const errors: string[] = []
    page.on('pageerror', () => errors.push('page'))
    page.on('console', (message) => {
      if (['warning', 'error'].includes(message.type())) errors.push(message.type())
    })
    page.on('request', (req) => {
      if (!req.url().startsWith(origin + '/')) errors.push('external')
      if (req.method() === 'POST') {
        const data: unknown = req.postDataJSON()
        writes.push(
          req.url().endsWith('/history/restore')
            ? 'restore'
            : data && typeof data === 'object' && 'action' in data
              ? String(data.action)
              : 'register',
        )
      }
    })
    await page.goto(origin)
    await page.getByRole('link', { name: 'Beta locale' }).click()
    if (!pilot) await page.getByRole('button', { name: 'Progetti Git' }).press('Enter')
    const panel = page.getByRole('region', { name: 'Progetti Git' })
    const button = (name: string) => panel.getByRole('button', { name, exact: true })
    const work = panel.getByRole('region', { name: 'Piano di sviluppo' })
    phase = 'registration'
    await expect(panel).toContainText('Nessun repository registrato.')
    if (pilot) {
      await expect(panel).toContainText('Pilot offline')
      await expect(panel.getByLabel('Cartella Git')).toHaveValue(name)
      await expect(page.getByRole('button', { name: 'Fixture', exact: true })).toHaveCount(0)
    } else await panel.getByLabel('Cartella Git').fill(name)
    await button('Registra progetto').press('Enter')
    await panel.getByLabel('Profilo di verifica').selectOption('test')
    await button('Salva profilo').press('Enter')
    await expect(panel.getByRole('status')).toContainText('Profilo configurato')
    phase = 'request'
    await panel.getByLabel('Richiesta originale').fill(example.request)
    await panel.getByLabel('Criteri di accettazione').fill(criterion(example))
    await button('Avvia richiesta').press('Enter')
    await expect(panel).toContainText(base)
    phase = 'proposal'
    await panel.getByRole('checkbox', { name: /Autorizzo la lettura/ }).check()
    await button('Suggerisci con peer locale').press('Enter')
    await expect(work).toContainText('Piano proposto')
    const digest = work.getByText(/Digest della proposta/).locator('code')
    await expect(digest).toHaveText(/^[0-9a-f]{64}$/)
    const confirmedDigest = await digest.textContent()
    assert.ok(confirmedDigest)
    await expect(work).toContainText('index.test.mjs')
    await expect(work).toContainText(
      { trim: 'Solo spazi esterni', lower: 'Minuscole', upper: 'Maiuscole' }[example.task],
    )
    const launch = button('Avvia piano locale')
    await expect(launch).toBeDisabled()
    await work.getByRole('checkbox', { name: /Confermo operazioni/ }).check()
    phase = 'execution'
    const started = performance.now()
    await launch.press('Enter')
    const gate = work.getByRole('heading', { name: 'Decisione richiesta' })
    await expect(gate).toBeVisible({ timeout: 30000 })
    const elapsed = Math.round(performance.now() - started)
    phase = 'review'
    const timeline = work.locator('.timeline li')
    const count = repair ? 6 : 4
    await expect(timeline).toHaveCount(count)
    const attemptIds = () => timeline.locator('.attempt-info p:first-child code').allTextContents()
    const ids = await attemptIds()
    assert.equal(new Set(ids).size, count)
    for (const id of ids) assert.match(id, /^[a-f0-9-]{36}$/)
    const verifyDispatches = () => {
      if (!pilot) assert.deepEqual([...dispatches].sort(), [...ids].sort())
    }
    verifyDispatches()
    if (repair) await expect(work).toContainText('Criteri superati · errore nel test generato')
    await expect(work).toContainText('QA · Tentativo ' + (repair ? 2 : 1) + ' · Test superati')
    await expect(work).toContainText('Review · Tentativo 1 · Approvato')
    const candidate = work.getByText(/SHA esaminato/).locator('code')
    const sha = (await candidate.textContent()) ?? ''
    assert.match(sha, /^[a-f0-9]{40}$/)
    const ref =
      (await work
        .getByText(/Destinazione/)
        .locator('code')
        .textContent()) ?? ''
    assert.match(ref, /^refs\/forgecrade\/private\/work\/[a-f0-9-]{36}$/)
    const run = ref.split('/').at(-1)
    assert.ok(run)
    const privateRepo = join(state, 'workflows', run, 'repo')
    const inspect = (...args: string[]) => git('-C', privateRepo, ...args)
    assert.equal(inspect('rev-parse', pilot ? pilotBranch : 'main').trim(), base)
    if (pilot) {
      assert.equal(
        inspect('for-each-ref', '--format=%(refname)', 'refs/heads').trim(),
        'refs/heads/' + pilotBranch,
      )
      assert.equal(
        git('for-each-ref', '--format=%(refname)', 'refs/heads').trim(),
        'refs/heads/' + pilotBranch,
      )
      await expect(panel).toContainText('1 / 8 richieste')
      await expect(panel).toContainText('pilot-base')
      await page.setViewportSize({ width: 360, height: 740 })
      await expect(button('Diff del candidato')).toBeVisible()
      assert.equal(
        await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
        true,
      )
      await page.setViewportSize({ width: 1440, height: 940 })
    }
    const trees = inspect('worktree', 'list', '--porcelain')
    assert.equal(trees.split('\n').filter((line) => line.startsWith('worktree ')).length, count + 1)
    assert.equal(inspect('diff', '--name-only', base, sha), 'index.mjs\nindex.test.mjs\n')
    if (repair) {
      assert.equal(inspect('diff', '--name-only', sha + '^', sha), 'index.test.mjs\n')
      assert.equal(inspect('show', '-s', '--format=%s', sha).trim(), 'examples 2 ' + ids[3])
      for (const row of [timeline.nth(4), timeline.nth(5)]) {
        await expect(row.locator('.attempt-info p').nth(1).locator('code')).toHaveText(sha)
      }
    }
    await button('Diff del candidato').press('Enter')
    const dialog = page.getByRole('dialog')
    await expect(dialog).toContainText(sha)
    await expect(dialog).toContainText('+++ b/index.mjs')
    await expect(dialog).toContainText('+++ b/index.test.mjs')
    await page.keyboard.press('Escape')
    phase = 'vectors'
    const result = await score(example, inspect('show', sha + ':index.mjs'))
    assert.equal(result.pass, result.total)
    const refs = () =>
      git('for-each-ref', '--format=%(objectname) %(refname)', 'refs/forgecrade').trim()
    assert.equal(refs(), '')
    assert.equal(snapshot(), before)
    await page.goto('about:blank')
    await stop()
    await start()
    phase = 'restart'
    await page.goto(origin + '/beta#projects')
    await expect(gate).toBeVisible()
    await expect(candidate).toHaveText(sha)
    await expect(digest).toHaveText(confirmedDigest)
    await expect(timeline).toHaveCount(count)
    assert.deepEqual(await attemptIds(), ids)
    verifyDispatches()
    assert.equal(inspect('worktree', 'list', '--porcelain'), trees)
    phase = 'decision'
    await button('Integra nella ref locale').press('Enter')
    await expect(work).toContainText('Integrato nella ref locale', { timeout: 15000 })
    await page.reload()
    await expect(work).toContainText('Integrato nella ref locale')
    await expect(button('Integra nella ref locale')).toHaveCount(0)
    await expect(digest).toHaveText(confirmedDigest)
    await button('Apri registro e audit').press('Enter')
    const audit = panel.locator('#project-audit')
    await expect(audit.getByText('Decisione registrata', { exact: true })).toHaveCount(1)
    await expect(audit.getByText('Piano autorizzato', { exact: true })).toHaveCount(1)
    assert.deepEqual(writes, ['register', 'configure', 'start', 'suggest', 'launch', 'decide'])
    assert.equal(refs(), sha + ' ' + ref)
    assert.equal(git('reflog', 'show', '--format=%H', ref), sha + '\n')
    assert.equal(snapshot(), before)
    assert.equal(git('remote'), '')
    assert.deepEqual(errors, [])
    assert.deepEqual(await attemptIds(), ids)
    await page.goto('about:blank')
    await stop()
    verifyDispatches()
    phase = 'pilot archive'
    const history = pilot ? checkPilotHistory(state, run, sha, ref, command, git) : undefined
    let shutdown: { secondInstance: 'blocked'; results: number } | undefined
    if (pilot) {
      phase = 'pilot shutdown'
      await start(true)
      const owner = child
      assert.ok(owner)
      await page.goto(origin + '/beta#projects')
      await panel.getByLabel('Storico richieste').selectOption({ value: '' })
      await panel.getByLabel('Richiesta originale').fill('Verifica la base di prova.')
      await panel
        .getByLabel('Criteri di accettazione')
        .fill('Il controllo locale termina con successo.')
      await button('Avvia richiesta').press('Enter')
      await button('Autorizza ed esegui test').press('Enter')
      await expect.poll(() => dispatches).toEqual(['check-completed'])
      await page.goto('about:blank')
      const exited = once(owner, 'exit', { signal: AbortSignal.timeout(30000) })
      owner.kill('SIGTERM')
      // The port really is available. The process must still own recovery.
      await expect.poll(() => probeLoopback().catch(() => false)).toBe(true)
      phase = 'pilot concurrent audit'
      const during = command('pilot-audit')
      const pending = JSON.parse(during).runs.find(
        (r: { status: string }) => r.status === 'checking',
      )
      assert.ok(pending && !pending.standalone)
      phase = 'pilot second instance'
      assert.throws(
        () => command('pilot'),
        (error: unknown) =>
          error instanceof Error &&
          'status' in error &&
          error.status === 1 &&
          'stderr' in error &&
          String(error.stderr).includes('Local service ownership unavailable'),
      )
      assert.equal(command('pilot-audit'), during)
      owner.send('persist')
      assert.equal((await exited)[0], 0)
      phase = 'pilot restart'
      const persisted = command('pilot-audit')
      const complete = JSON.parse(persisted).runs.find(
        (r: { run: string }) => r.run === pending.run,
      )
      assert.equal(complete.status, 'passed')
      assert.equal(complete.standalone.exit, 0)
      const events: string[] = complete.audit.map((entry: { event: string }) => entry.event)
      assert.deepEqual(events, ['start', 'authorize', 'result'])
      shutdown = {
        secondInstance: 'blocked',
        results: events.filter((event) => event === 'result').length,
      }
      await start()
      await page.goto(origin + '/beta#projects')
      await expect(panel).toContainText('2 / 8 richieste')
      phase = 'pilot dashboard restore'
      assert.ok(history)
      await panel.getByText('Ripristina una copia storica').press('Enter')
      await expect(
        panel.getByText('node apps/local/dist/cli.js snapshot pilot', { exact: true }),
      ).toBeVisible()
      await panel.getByLabel('Impronta SHA-256 del backup').fill(history.digest)
      await button('Ripristina separatamente').press('Enter')
      await expect(panel).toContainText('Copia storica verificata')
      await expect(panel).toContainText('Da verificare manualmente 0')
      await expect(panel).toContainText('2 / 8 richieste')
      await page.goto('about:blank')
      await stop()
      assert.equal(command('pilot-audit'), persisted)
      assert.deepEqual(dispatches, ['check-completed'])
      assert.deepEqual(writes.slice(6), ['start', 'authorize', 'restore'])
      assert.deepEqual(errors, [])
    }
    assert.equal(snapshot(), before)
    assert.equal(refs(), sha + ' ' + ref)
    return {
      name,
      base,
      sha,
      gateMs: elapsed,
      ...(pilot
        ? { history, shutdown, dashboardRestore: true }
        : { dispatches: dispatches.length }),
      ...result,
    }
  } finally {
    try {
      await browser?.close()
    } finally {
      try {
        await stop()
      } finally {
        rmSync(root, { recursive: true, force: true })
      }
    }
  }
}

async function main() {
  process.umask(0o077)
  const repair = process.argv[2] === '--repair'
  for (const sample of pilot ? [cases[2]] : repair ? [cases[1]] : cases) {
    const row = await qualify(sample, repair)
    console.log(JSON.stringify({ profile: 'peer', ...row }))
  }
}
main().catch(() => {
  console.error('Release smoke failed at ' + phase)
  process.exitCode = 1
})
