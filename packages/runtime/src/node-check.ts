import { execFile } from 'node:child_process'
import { env } from './toy.js'

// Only internal profile adapters supply argv. Never pass browser input as a command.
export function runNode(
  stage: string,
  args: string[],
  signal?: AbortSignal,
  timeout = 8000,
  build = false,
  confirmStart = false,
) {
  // The trusted Node preload runs after bwrap and prlimit, before the project entry point.
  const marker = 'forgecrade-node-started'
  return new Promise<{ status: number; stdout: string; started: boolean }>((resolve) => {
    signal?.throwIfAborted()
    execFile(
      '/usr/bin/bwrap',
      [
        '--die-with-parent',
        '--unshare-all',
        '--new-session',
        '--clearenv',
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
        '--ro-bind',
        stage,
        '/check',
        ...(build ? ['--size', '16777216', '--tmpfs', '/output'] : []),
        '--chdir',
        '/check',
        '/usr/bin/prlimit',
        '--cpu=4',
        '--as=2147483648',
        '--nproc=1024',
        '--',
        '/usr/bin/node',
        ...(confirmStart
          ? ['--import', `data:text/javascript,process.stderr.write('${marker}')`]
          : []),
        ...args,
      ],
      {
        cwd: stage,
        env,
        encoding: 'utf8',
        signal,
        timeout,
        killSignal: 'SIGKILL',
        maxBuffer: 65536,
      },
      (error, stdout, stderr) =>
        resolve({
          status: error ? (typeof error.code === 'number' ? error.code : -1) : 0,
          stdout,
          // node --test relays the test process's stderr as TAP diagnostics.
          started: stderr.startsWith(marker) || stdout.includes('# ' + marker),
        }),
    ).stdin?.end()
  })
}
