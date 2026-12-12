import { existsSync } from 'node:fs'
import { join } from 'node:path'

// TaskService runs synchronously. Order the two processes by markers, never by elapsed time.
export function waitFor(root: string, marker: 'missing' | 'completed' | 'paused') {
  const deadline = performance.now() + 10000
  const pause = new Int32Array(new SharedArrayBuffer(4))
  while (!existsSync(join(root, marker))) {
    if (performance.now() > deadline) throw new Error('Missing barrier ' + marker)
    Atomics.wait(pause, 0, 0, 5)
  }
}
