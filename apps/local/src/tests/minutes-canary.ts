// Manual Linux qualification. Never invoked by the build, pnpm check or the launcher.
import assert from 'node:assert/strict'
import { execFileSync, spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, readFileSync, readdirSync } from 'node:fs'
import { homedir } from 'node:os'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline/promises'
import { fileURLToPath } from 'node:url'
import { FormatEvidence, FormatGate, formatRef } from '@forgecrade/contracts'
import { turnReceipt, env, gitOptions } from '@forgecrade/runtime'
import { chromium, expect } from '@playwright/test'
import { browserPath } from '../../../../scripts/engine.mjs'
import { decision, registry, review } from '../format.js'
import { confirm, original } from '../format-git.js'
import { fingerprint } from './reply-loss.js'

const origin = 'http://127.0.0.1:4317'
const root = resolve('.forgecrade/t3-plan/minutes')
const marker = resolve('.forgecrade/m13')
const repo = join(root, 'repo')
const read = (file: string) => readFileSync(file, 'utf8')
const json = (name: string): unknown => JSON.parse(read(join(root, name)))
const git = (...args: string[]) =>
  execFileSync('/usr/bin/git', [...gitOptions, ...args], {
    cwd: repo,
    env,
    encoding: 'utf8',
    timeout: 5000,
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim()
let phase = 'setup'

function checkTurns() {
  const { base, run } = registry.parse(json('registry.json'))
  original(repo, base)
  assert.ok(!existsSync(join(marker, 'blocked')))
  const evidence = FormatEvidence.parse(json('evidence.json'))
  const sha = evidence.candidate
  assert.equal(evidence.exit, 0)
  assert.equal(git('rev-list', '--parents', '-1', sha), sha + ' ' + base)
  // T3 owns separate checkpoint refs outside the branch histories.
  assert.equal(git('rev-list', '--count', '--branches'), '2')
  const durations: number[] = []
  for (const role of ['minutes', 'inspect']) {
    const key = run + '-' + role
    assert.equal(read(join(marker, role + '.start')), key)
    const receipt = turnReceipt.parse(json('t3-receipts/' + key + '.receipt'))
    const turn = receipt.turn
    const records = join(role, 'intervals')
    assert.deepEqual(readdirSync(join(root, records)).sort(), [
      turn.worktree + '.json',
      turn.worktree + '.started',
    ])
    assert.deepEqual(json(join(records, turn.worktree + '.json')), {
      startedAt: turn.startedAt,
      completedAt: turn.completedAt,
    })
    assert.equal(read(join(root, records, turn.worktree + '.started')), String(turn.startedAt))
    durations.push(turn.completedAt - turn.startedAt)
    if (role === 'minutes') {
      for (const file of ['held', 'observed'])
        assert.equal(read(join(marker, file)), fingerprint(receipt))
      assert.equal(receipt.output, 'DONE')
      assert.deepEqual(turn, evidence.implementation)
      assert.equal(turn.inputSha, base)
    } else {
      assert.notEqual(turn.threadId, evidence.implementation.threadId)
      assert.equal(turn.inputSha, sha)
      assert.equal(receipt.output, 'APPROVE ' + sha)
      assert.deepEqual(review.parse(json('review.json')), { pass: true, turn })
    }
  }
  const gate = FormatGate.parse(json('gate.json'))
  assert.deepEqual(gate, {
    base,
    run,
    candidate: sha,
    expiresAt: gate.expiresAt,
    destination: formatRef,
  })
  return { gate, durations, tests: evidence.output }
}

async function main() {
  process.umask(0o077)
  assert.equal(process.argv.length, 3)
  assert.equal(process.argv[2], '--live-minutes')
  assert.equal(process.cwd(), resolve(fileURLToPath(new URL('../../../../', import.meta.url))))
  const { FORGECRADE_T3_BINARY, FORGECRADE_CODEX_BINARY } = process.env
  assert.ok(FORGECRADE_T3_BINARY && FORGECRADE_CODEX_BINARY)
  // Refuse existing checkouts with state, even after an interrupted canary.
  mkdirSync('.forgecrade')
  mkdirSync(marker)
  const home = join(marker, 'profile')
  mkdirSync(home)
  const clean = {
    PATH: '/usr/bin:/bin',
    HOME: home,
    LANG: 'C.UTF-8',
    GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_GLOBAL: '/dev/null',
    GIT_TERMINAL_PROMPT: '0',
  }
  let child: ChildProcess | undefined
  async function start(first = false) {
    const running = spawn(
      process.execPath,
      [
        '--import',
        './apps/local/dist/tests/reply-preload.js',
        'apps/local/dist/cli.js',
        'serve-t3',
      ],
      {
        env: {
          ...clean,
          FORGECRADE_T3_BINARY,
          FORGECRADE_CODEX_BINARY,
          FORGECRADE_CODEX_AUTH:
            process.env.FORGECRADE_CODEX_AUTH ?? join(homedir(), '.codex/auth.json'),
          MINUTES_CANARY: first ? 'first' : 'observe',
        },
        stdio: ['ignore', 'pipe', 'ignore'],
      },
    )
    child = running
    await new Promise<void>((ready, fail) => {
      const timer = setTimeout(() => fail(new Error('timeout')), 25000)
      const done = (ok: boolean) => {
        clearTimeout(timer)
        if (ok) ready()
        else fail(new Error('service'))
      }
      running.once('error', () => done(false))
      running.once('exit', () => done(false))
      let banner = ''
      running.stdout.on('data', (data) => {
        banner = (banner + data).slice(-4096)
        if (banner.includes('T3 / Codex fixture · ' + origin + '/beta')) done(true)
      })
    })
  }
  async function stop() {
    if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return
    const closed = once(child, 'exit')
    child.kill('SIGTERM')
    const timer = setTimeout(() => child?.kill('SIGKILL'), 15000)
    try {
      assert.equal((await closed)[0], 0)
    } finally {
      clearTimeout(timer)
    }
  }
  const browser = await chromium.launch({ executablePath: browserPath(), env: clean })
  try {
    const page = await browser.newPage({
      locale: 'it-IT',
      viewport: { width: 1440, height: 940 },
      serviceWorkers: 'block',
    })
    page.setDefaultTimeout(15000)
    const actions: string[] = []
    let errors = 0
    page.on('pageerror', () => errors++)
    page.on('console', (message) => {
      if (message.type() === 'error') errors++
    })
    page.on('request', (req) => {
      if (req.method() === 'POST') actions.push(req.postDataJSON()?.minutes?.action)
    })
    const panel = page.getByRole('region', { name: 'Minutes' })
    const button = (name: string) => panel.getByRole('button', { name, exact: true })
    const label = panel.getByRole('status')
    async function open() {
      await page.goto(origin)
      await page.getByRole('link', { name: 'Beta locale' }).click()
      await expect(panel).toBeVisible()
    }
    async function restart() {
      await page.goto('about:blank')
      await stop()
      await start()
      await open()
    }
    const empty = () => assert.equal(git('for-each-ref', 'refs/forgecrade'), '')
    phase = 'registration'
    await start(true)
    await open()
    await button('Crea e registra Minutes').click()
    await expect(label).toHaveText('Pronto')
    const { base, run } = registry.parse(json('registry.json'))
    original(repo, base)
    empty()
    phase = 'terminal implementation reply'
    const began = Date.now()
    await button('Avvia Minutes con Codex').click()
    await expect(label).toHaveText(
      /Da riconciliare|Verifica non superata|In attesa di approvazione/,
      { timeout: 335000 },
    )
    await expect(label).toHaveText('Da riconciliare')
    const held = Date.now()
    assert.ok(existsSync(join(marker, 'held')))
    const key = join(root, 't3-receipts', run + '-minutes')
    const intent = read(key + '.intent')
    const digest = read(join(marker, 'held'))
    const paused = async () => {
      original(repo, base)
      assert.equal(read(key + '.intent'), intent)
      assert.equal(read(join(marker, 'held')), digest)
      assert.ok(!existsSync(join(marker, 'blocked')))
      await expect(label).toHaveText('Da riconciliare')
      await expect(button('Approva consegna locale')).toHaveCount(0)
      for (const file of [
        key + '.receipt',
        join(root, 'evidence.json'),
        join(marker, 'inspect.start'),
        join(root, 'review.json'),
        join(root, 'gate.json'),
        join(root, 'decision.json'),
      ])
        assert.ok(!existsSync(file))
      empty()
    }
    await paused()
    phase = 'restart'
    await restart()
    await paused()
    phase = 'reconciliation'
    const resumed = Date.now()
    const endpoint = origin + '/api/beta'
    await Promise.all([
      page.waitForResponse(
        (r) => r.url() === endpoint && r.request().method() === 'POST' && r.ok(),
      ),
      button('Riconcilia Minutes').click(),
    ])
    // Only a poll after the reconciliation request can confirm a renewed pause.
    const response = await page.waitForResponse(
      async (r) =>
        r.url() === endpoint &&
        r.request().method() === 'GET' &&
        r.ok() &&
        (await r.json()).minutes.status !== 'running',
      { timeout: 195000 },
    )
    if ((await response.json()).minutes.status === 'paused') {
      await paused()
      assert.deepEqual(actions, ['register', 'start', 'reconcile'])
      phase = 'paused without gate or delivery'
      console.log(
        JSON.stringify({
          phase,
          base,
          actions,
          errors,
          sameReply:
            existsSync(join(marker, 'observed')) && read(join(marker, 'observed')) === digest,
          toPauseMs: held - began,
          restartMs: resumed - held,
          reconcileMs: Date.now() - resumed,
        }),
      )
      throw new Error('Review unavailable')
    }
    const recovered = Date.now()
    assert.equal(read(key + '.intent'), intent)
    assert.equal(read(join(marker, 'observed')), digest)
    empty()
    await expect(label).toHaveText('In attesa di approvazione')
    const proof = checkTurns()
    const { gate } = proof
    const sha = gate.candidate
    await panel.getByText('Diff del modulo e del test').click()
    await expect(panel.locator('pre')).toHaveText(FormatEvidence.parse(json('evidence.json')).diff)
    await expect(panel.getByText(/SHA candidato/)).toContainText(sha)
    await expect(panel.getByText(/Review indipendente/)).toContainText(sha)
    await expect(panel.getByText(/Exit 0/)).toBeVisible()
    assert.deepEqual(actions, ['register', 'start', 'reconcile'])
    assert.equal(errors, 0)
    const metrics = {
      base,
      sha,
      turnMs: proof.durations,
      tests: proof.tests,
      toPauseMs: held - began,
      restartMs: resumed - held,
      reconcileThroughReviewMs: recovered - resumed,
    }
    console.log(JSON.stringify({ phase: 'review', ...metrics }))
    phase = 'explicit approval'
    const input = createInterface({ input: process.stdin, output: process.stdout })
    try {
      const answer = await input.question('SHA verificato per la consegna locale? ', {
        signal: AbortSignal.timeout(300000),
      })
      assert.equal(answer, sha)
    } finally {
      input.close()
    }
    assert.deepEqual(checkTurns(), proof)
    empty()
    const accepted = Date.now()
    await button('Approva consegna locale').click()
    await expect(label).toHaveText('Consegnato nella ref locale', { timeout: 20000 })
    const approvedMs = Date.now() - accepted
    phase = 'delivery'
    const verify = () => {
      assert.deepEqual(checkTurns(), proof)
      const choice = decision.parse(json('decision.json'))
      assert.deepEqual(choice, { ...gate, action: 'approve', at: choice.at })
      assert.ok(choice.at < gate.expiresAt)
      confirm(repo, run, sha, base)
      assert.equal(git('for-each-ref', '--format=%(refname)', 'refs/forgecrade'), formatRef)
      assert.deepEqual(actions, ['register', 'start', 'reconcile', 'approve'])
      assert.equal(errors, 0)
    }
    verify()
    await restart()
    await expect(label).toHaveText('Consegnato nella ref locale')
    verify()
    console.log(JSON.stringify({ phase: 'delivered', ...metrics, approvedMs, actions, errors }))
  } finally {
    try {
      await browser.close()
    } finally {
      await stop()
    }
  }
}
main().catch(() => {
  console.error('Minutes canary stopped at ' + phase)
  process.exitCode = 1
})
