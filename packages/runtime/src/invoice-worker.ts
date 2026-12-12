import { workerData, parentPort } from 'node:worker_threads'
import type { ModuleId } from '@forgecrade/contracts'

function compute({
  net,
  tax,
  task,
  defect,
}: {
  net: number
  tax: number
  task: ModuleId
  defect: 'initial' | 'persistent' | 'none'
}) {
  switch (task) {
    case 'net':
      return 100
    case 'tax':
      return defect === 'initial' ? 21 : defect === 'persistent' ? 20 : 22
    case 'total':
      return net + tax
    case 'summary':
      return net * 2
  }
}
parentPort?.postMessage(compute(workerData))
