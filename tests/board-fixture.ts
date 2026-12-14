import { spawn, type ChildProcess } from 'node:child_process'
import { once } from 'node:events'
import { createInterface } from 'node:readline'
import { stripVTControlCharacters } from 'node:util'
import type { TestInfo } from '@playwright/test'

// Each worker has a pair of dedicated loopback ports. Fastify checks Host and
// Origin against the configured port, which must also survive fixture restarts.
export function boardFixture(
  root: string,
  { parallelIndex }: Pick<TestInfo, 'parallelIndex'>,
  kind: 'project' | 't3',
  scenario: string,
) {
  const port = 24000 + 2 * parallelIndex + (kind === 't3' ? 1 : 0)
  const base = 'http://127.0.0.1:' + port
  let child: ChildProcess | undefined
  let launches = 0

  async function start() {
    const attempt = ++launches
    const running = spawn(
      process.execPath,
      ['apps/local/dist/tests/' + kind + '-board.js', root, String(port), scenario],
      { stdio: ['ignore', 'pipe', 'pipe'] },
    )
    child = running
    // Do not forward stderr, paths, command arguments or stack traces to CI.
    let reason = 'unknown'
    const diagnostics = createInterface({ input: running.stderr })
    diagnostics.on('line', (line) => {
      const match =
        /^\s*code: '(EADDRINUSE|EACCES|ENOENT|ERR_SQLITE_ERROR|ERR_MODULE_NOT_FOUND)'/.exec(
          stripVTControlCharacters(line),
        )
      if (match?.[1]) reason = match[1]
    })
    await new Promise<void>((ready, fail) => {
      const out = createInterface({ input: running.stdout })
      out.on('line', (line) => {
        if (line === 'READY') ready()
      })
      const label = kind + ' fixture before READY (port ' + port + ', launch ' + attempt + ')'
      running.once('error', () => fail(new Error(label + ': spawn failed')))
      // close follows stream drainage, including the last diagnostic line.
      running.once('close', (code, signal) =>
        fail(new Error(label + ': ' + reason + ', exit ' + code + ', signal ' + signal)),
      )
    })
  }
  async function stop(signal: NodeJS.Signals = 'SIGTERM') {
    if (!child || child.exitCode !== null || child.signalCode !== null) return
    const exited = once(child, 'exit')
    child.kill(signal)
    await exited
  }
  return { base, start, stop, signal: () => child?.signalCode }
}
