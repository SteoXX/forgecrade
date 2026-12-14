import { spawnSync } from 'node:child_process'
import { openSync, closeSync } from 'node:fs'
import { directory, env, ensure } from './toy.js'

// An inherited open file description keeps the directory lock alive even if the
// coordinator dies while its synchronous child is still using the checkout.
export function acquire(root: string, signal?: AbortSignal, shared = false) {
  const fd = openSync(directory(root), 'r')
  try {
    signal?.throwIfAborted()
    const lock = spawnSync('flock', ['--nonblock', ...(shared ? ['--shared'] : []), '3'], {
      env,
      timeout: 5000,
      stdio: ['ignore', 'ignore', 'ignore', fd],
    })
    ensure(!lock.error && lock.status === 0)
    signal?.throwIfAborted()
    return fd
  } catch (error) {
    closeSync(fd)
    throw error
  }
}

export function withFixtureLock<T>(root: string, run: (fd: number) => T, signal?: AbortSignal) {
  const fd = acquire(root, signal)
  try {
    return run(fd)
  } finally {
    closeSync(fd)
  }
}

export const localOwner = {
  pid: process.pid,
  exited(pid: number) {
    try {
      process.kill(pid, 0)
      return false
    } catch (error) {
      return error instanceof Error && 'code' in error && error.code === 'ESRCH'
    }
  },
}

// Keep the open description (and flock) until the asynchronous operation settles.
export async function withFixtureLockAsync<T>(
  root: string,
  run: (fd: number) => Promise<T>,
  signal?: AbortSignal,
) {
  const fd = acquire(root, signal)
  try {
    return await run(fd)
  } finally {
    closeSync(fd)
  }
}
