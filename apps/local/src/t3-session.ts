import { createConnection } from 'node:net'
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
} from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { setTimeout } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { ProviderStop, type T3PlanPort } from '@forgecrade/runtime'
import { z } from 'zod'

const exec = promisify(execFile)
const wrapper = fileURLToPath(new URL('../../../scripts/t3-codex.py', import.meta.url))
const interval = z.strictObject({
  startedAt: z.int().positive(),
  completedAt: z.int().positive(),
})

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

// Even --version can leave helper links under HOME. Keep discovery out of
// the durable tree, where a link must still stop the next engine preflight.
export async function checkCodexVersion(codex: string, signal: AbortSignal) {
  signal.throwIfAborted()
  const probe = mkdtempSync(join(tmpdir(), 'forgecrade-version-'))
  try {
    const child = await exec(codex, ['--version'], {
      env: { PATH: '/usr/bin:/bin', HOME: probe, LANG: 'C.UTF-8' },
      cwd: probe,
      timeout: 5000,
      signal,
      maxBuffer: 64000,
    })
    if (child.stdout.trim() !== 'codex-cli 0.177.1') throw new Error('Unsupported Codex release')
  } finally {
    rmSync(probe, { recursive: true, force: true })
  }
}

export function t3Session(
  directory: string,
  invoice: string,
  lifetime: AbortSignal,
  role?: 'minutes' | 'inspect' | 'module' | 'examples' | 'audit' | 'suggest' | 'solo',
): T3PlanPort {
  const t3 = file(process.env.FORGECRADE_T3_BINARY, true)
  const codex = file(process.env.FORGECRADE_CODEX_BINARY, true)
  file(join(dirname(codex), 'codex-code-mode-host'), true)
  let auth: string
  try {
    auth = file(process.env.FORGECRADE_CODEX_AUTH ?? join(homedir(), '.codex/auth.json'))
    const identity = z.object({ auth_mode: z.literal('chatgpt') })
    identity.parse(JSON.parse(readFileSync(auth, 'utf8')))
  } catch {
    throw new ProviderStop('auth')
  }
  file(wrapper, true)
  const home = join(directory, 't3-home')
  const runtime = join(directory, 't3-runtime')
  for (const path of [home, join(runtime, 'worktrees')])
    mkdirSync(path, { mode: 0o700, recursive: true })
  const privateScript = file(join(dirname(wrapper), 't3-private.py'), true)
  if (realpathSync(join(dirname(t3), 't3')) !== t3) throw new Error('Expected pinned T3 bundle')
  const socket = mkdtempSync(join(tmpdir(), 'forgecrade-egress-'))
  for (const name of ['control', 'broker']) mkdirSync(join(socket, name), { mode: 0o700 })
  const control = join(socket, 'control', 'cli.sock')
  const env = {
    PATH: '/usr/bin:/bin',
    HOME: home,
    LANG: 'C.UTF-8',
    GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_GLOBAL: '/dev/null',
    GIT_TERMINAL_PROMPT: '0',
    FORGECRADE_INVOICE: invoice,
    ...(role && { FORGECRADE_FORMAT_ROLE: role }),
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
    await checkCodexVersion(codex, lifetime)
    const repo = join(invoice, 'repo')
    proxy = launch(['proxy', join(socket, 'proxy.sock')], env, home)
    server = launch(
      [
        'serve',
        '/usr/bin/bwrap',
        '--unshare-all',
        '--die-with-parent',
        '--new-session',
        '--clearenv',
        '--setenv',
        'HOME',
        home,
        '--setenv',
        'LANG',
        'C.UTF-8',
        '--setenv',
        'PATH',
        '/runtime:/usr/bin:/bin',
        '--setenv',
        'GIT_CONFIG_NOSYSTEM',
        '1',
        '--setenv',
        'GIT_CONFIG_GLOBAL',
        '/dev/null',
        '--setenv',
        'GIT_TERMINAL_PROMPT',
        '0',
        '--setenv',
        'FORGECRADE_T3_HOME',
        runtime,
        '--ro-bind',
        '/usr',
        '/usr',
        '--symlink',
        'usr/bin',
        '/bin',
        '--symlink',
        'usr/lib',
        '/lib',
        '--symlink',
        'usr/lib64',
        '/lib64',
        '--dev',
        '/dev',
        '--proc',
        '/proc',
        '--tmpfs',
        '/tmp',
        '--ro-bind',
        dirname(t3),
        '/opt/t3',
        '--ro-bind',
        privateScript,
        '/runtime/codex',
        '--ro-bind',
        privateScript,
        '/runtime/private.py',
        '--bind',
        home,
        home,
        '--bind',
        runtime,
        runtime,
        '--bind',
        role ? join(repo, '.git') : repo,
        role ? join(repo, '.git') : repo,
        '--bind',
        join(socket, 'control'),
        '/control',
        '--ro-bind',
        join(socket, 'broker'),
        '/broker',
        '--chdir',
        repo,
        '/usr/bin/python3',
        '/runtime/private.py',
      ],
      env,
      home,
    )
    for (let attempt = 0; attempt < 80; attempt++) {
      lifetime.throwIfAborted()
      if (!running(proxy) || !running(server)) break
      if (
        existsSync(join(socket, 'proxy.sock')) &&
        existsSync(join(socket, 'broker', 'codex.sock')) &&
        existsSync(control)
      )
        return
      await setTimeout(200, undefined, { signal: lifetime })
    }
    throw new Error('Private T3 session unavailable')
  }
  function resetTransport() {
    server?.kill()
    proxy?.kill()
    server = undefined
    proxy = undefined
    startup = undefined
    for (const path of [control, join(socket, 'broker', 'codex.sock'), join(socket, 'proxy.sock')])
      rmSync(path, { force: true })
  }
  async function ready() {
    lifetime.throwIfAborted()
    if (startup) await startup
    if (server && proxy && (!running(server) || !running(proxy))) resetTransport()
    startup ??= start().catch((error) => {
      resetTransport()
      throw error
    })
    await startup
  }

  return {
    worktrees: join(runtime, 'worktrees', 'repo'),
    interval(worktree) {
      return interval.parse(
        JSON.parse(readFileSync(join(directory, 'intervals', worktree + '.json'), 'utf8')),
      )
    },
    async cli(args, signal, authorize) {
      await ready()
      if (!server || !running(server)) throw new Error('Private T3 session ended')
      const request = AbortSignal.any([lifetime, signal])
      request.throwIfAborted()
      return new Promise<string>((resolve, reject) => {
        const client = createConnection({ path: control, signal: request })
        let output = ''
        let waiting = !!authorize
        client.setEncoding('utf8')
        client.setTimeout(15000, () => client.destroy(new Error('T3 timeout')))
        client.on('connect', () => client.write(JSON.stringify(args) + '\n'))
        client.on('data', (chunk) => {
          output += chunk
          if (waiting && output.includes('\n')) {
            waiting = false
            try {
              request.throwIfAborted()
              if (output !== 'authorize\n' || !authorize) throw new Error('Invalid T3 handshake')
              output = ''
              client.write(JSON.stringify(authorize()) + '\n')
            } catch {
              client.destroy(new Error('T3 dispatch rejected'))
            }
          }
          if (output.length > 256000) client.destroy(new Error('Oversized T3 reply'))
        })
        client.on('error', reject)
        client.on('end', () => (output ? resolve(output) : reject(new Error('T3 command failed'))))
      })
    },
  }
}
