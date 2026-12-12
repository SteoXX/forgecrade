import { workerData, parentPort } from 'node:worker_threads'
import { z } from 'zod'
import { moduleId } from '@forgecrade/contracts'

const input = z.strictObject({
  net: z.int().min(0).max(999),
  tax: z.int().min(0).max(999),
  task: moduleId,
  defect: z.enum(['initial', 'persistent', 'none']),
})
function compute({ net, tax, task, defect }: z.infer<typeof input>) {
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
parentPort?.postMessage(compute(input.parse(workerData)))
