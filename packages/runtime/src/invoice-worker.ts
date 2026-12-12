import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { workerData, parentPort } from 'node:worker_threads'
import type { ModuleId } from '@forgecrade/contracts'

function compute({
  path,
  task,
  defect,
}: {
  path: string
  task: ModuleId
  defect: 'initial' | 'persistent' | 'none'
}) {
  const read = (id: 'net' | 'tax') => Number(readFileSync(join(path, id + '.txt'), 'utf8'))
  switch (task) {
    case 'net':
      return 100
    case 'tax':
      return defect === 'initial' ? 21 : defect === 'persistent' ? 20 : 22
    case 'total':
      return read('net') + read('tax')
    case 'summary':
      return read('net') * 2
  }
}
parentPort?.postMessage(compute(workerData))
