import { execFile, spawn, type ChildProcess } from 'node:child_process'
import { constants } from 'node:fs'
import {
  accessSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
} from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { setTimeout } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import type { T3PlanPort } from '@forgecrade/runtime'
import { z } from 'zod'

const exec = promisify(execFile)
const wrapper = fileURLToPath(new URL('../../../scripts/t3-codex.py', import.meta.url))
const interval = z.strictObject({
  startedAt: z.int().positive(),
  completedAt: z.int().positive(),
})
const port = 38241

function file(path: string | undefined, executable = false) {
  if (!path || !isAbsolute(path)) throw new Error('Missing local runtime path')
  const resolved = realpathSync(path)
  if (!lstatSync(resolved).isFile()) throw new Error('Invalid local runtime file')
  accessSync(resolved, executable ? constants.X_OK : constants.R_OK)
  return resolved
}

function launch(args: string[], env: NodeJS.ProcessEnv, cwd: string) {
  const child = spawn('/usr/bin/python3', [wrapper, ...args], { env, cwd, stdio: 'ignore' })
  child.on('error', () => undefined)
  return child
}

function running(child: ChildProcess) {
  return child.pid !== undefined && child.exitCode === null && child.signalCode === null
}

export function t3Session(directory: string, invoice: string, lifetime: AbortSignal) {
  const t3 = file(process.env.FORGECRADE_T3_BINARY, true)
  const codex = file(process.env.FORGECRADE_CODEX_BINARY, true)
  file(join(dirname(codex), 'codex-code-mode-host'), true)
  const auth = file(process.env.FORGECRADE_CODEX_AUTH ?? join(homedir(), '.codex/auth.json'))
  const identity = z.object({ auth_mode: z.literal('chatgpt') })
  identity.parse(JSON.parse(readFileSync(auth, 'utf8')))
  file(wrapper, true)
  const home = join(directory, 't3-home')
  const runtime = join(directory, 't3-runtime')
  const bin = join(home, 'bin')
  for (const path of [bin, join(runtime, 'worktrees')])
    mkdirSync(path, { mode: 0o700, recursive: true })
  const shim = join(bin, 'codex')
  if (!existsSync(shim)) symlinkSync(wrapper, shim)
  if (realpathSync(shim) !== wrapper) throw new Error('Invalid Codex launcher')

  const socket = mkdtempSync(join(tmpdir(), 'forgecrade-egress-'))
  const env = {
    PATH: bin + ':/usr/bin:/bin',
    HOME: home,
    LANG: 'C.UTF-8',
    GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_GLOBAL: '/dev/null',
    GIT_TERMINAL_PROMPT: '0',
    FORGECRADE_INVOICE: invoice,
    FORGECRADE_T3_HOME: runtime,
    FORGECRADE_PROXY_DIR: socket,
    FORGECRADE_CODEX_BINARY: codex,
    FORGECRADE_CODEX_AUTH: auth,
  }
  let server: ChildProcess | undefined
  let proxy: ChildProcess | undefined
  let startup: Promise<void> | undefined
  function stop() {
    server?.kill()
    proxy?.kill()
    rmSync(socket, { recursive: true, force: true })
  }
  lifetime.addEventListener('abort', stop, { once: true })

  async function start() {
    lifetime.throwIfAborted()
    const options = { env, cwd: home, timeout: 5000, signal: lifetime, maxBuffer: 64_000 }
    const version = await exec(t3, ['--version'], options)
    if (version.stdout.trim() !== 't3 v0.1.16') throw new Error('Unsupported T3 release')
    const childVersion = await exec(codex, ['--version'], options)
    if (childVersion.stdout.trim() !== 'codex-cli 0.177.1')
      throw new Error('Unsupported Codex release')
    const probe = await fetch('http://127.0.0.1:' + port, {
      signal: AbortSignal.timeout(600),
    }).then(
      () => true,
      () => false,
    )
    if (probe) throw new Error('T3 loopback port is in use')
    proxy = launch(['proxy', join(socket, 'proxy.sock')], env, home)
    server = launch(
      [
        'serve',
        t3,
        'serve',
        '--mode=desktop',
        '--host=127.0.0.1',
        '--port=' + port,
        '--no-browser',
        '--base-dir',
        runtime,
      ],
      env,
      home,
    )
    for (let attempt = 0; attempt < 30; attempt++) {
      lifetime.throwIfAborted()
      if (!running(proxy) || !running(server)) break
      if (existsSync(join(socket, 'proxy.sock'))) {
        const response = await fetch('http://127.0.0.1:' + port, {
          signal: AbortSignal.any([lifetime, AbortSignal.timeout(600)]),
        }).catch(() => undefined)
        if (response?.ok && running(server)) return
      }
      await setTimeout(200, undefined, { signal: lifetime })
    }
    throw new Error('Private T3 session unavailable')
  }
  async function ready() {
    startup ??= start()
    await startup
  }

  return {
    worktrees: join(runtime, 'worktrees', 'repo'),
    interval(worktree) {
      return interval.parse(
        JSON.parse(readFileSync(join(directory, 'intervals', worktree + '.json'), 'utf8')),
      )
    },
    async cli(args, signal) {
      await ready()
      if (!server || !running(server)) throw new Error('Private T3 session ended')
      const request = AbortSignal.any([lifetime, signal])
      request.throwIfAborted()
      const { stdout } = await exec(t3, [...args, '--base-dir', runtime], {
        env,
        cwd: home,
        signal: request,
        timeout: 15_000,
        maxBuffer: 256_000,
      })
      return stdout
    },
  } satisfies T3PlanPort
}
