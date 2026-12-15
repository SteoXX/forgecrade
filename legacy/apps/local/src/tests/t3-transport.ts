// Opt-in HADES smoke check. No real credentials or inference.
import { strict as assert } from 'node:assert'
import { execFileSync } from 'node:child_process'
import { existsSync, mkdtempSync, mkdirSync, rmSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { setTimeout } from 'node:timers/promises'
import { t3Session } from '../t3-session.js'

const root = mkdtempSync(join(tmpdir(), 'forge-t3-probe-'))
const invoice = join(root, 'invoice')
const lifetime = new AbortController()

function sandbox() {
  const children = readFileSync(
    '/proc/' + process.pid + '/task/' + process.pid + '/children',
    'utf8',
  )
  const ids = children
    .trim()
    .split(/\s+/)
    .filter((id) => id && readFileSync('/proc/' + id + '/comm', 'utf8').trim() === 'bwrap')
  assert.equal(ids.length, 1)
  return Number(ids[0])
}

try {
  mkdirSync(invoice)
  const repo = join(invoice, 'repo')
  execFileSync('git', ['init', '-q', '-b', 'main', repo])
  process.env.FORGECRADE_CODEX_AUTH = join(root, 'auth.json')
  writeFileSync(process.env.FORGECRADE_CODEX_AUTH, JSON.stringify({ auth_mode: 'chatgpt' }))
  const session = t3Session(root, invoice, lifetime.signal)
  const threads = async () => {
    const result: unknown = JSON.parse(
      await session.cli(['thread', 'list', '--project', repo, '--json'], lifetime.signal),
    )
    assert.ok(Array.isArray(result))
    return result.length
  }
  const count = await threads()
  const pid = sandbox()
  process.kill(pid, 'SIGTERM')
  for (let i = 0; i < 100 && existsSync('/proc/' + pid); i++) await setTimeout(50)
  assert.equal(await threads(), count)
  assert.notEqual(sandbox(), pid)
  console.log('T3 restarted without creating another thread')
} finally {
  lifetime.abort()
  await setTimeout(500)
  rmSync(root, { recursive: true, force: true })
}
