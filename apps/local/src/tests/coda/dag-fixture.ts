import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { ExecutionTapeV1, PlanV1, type PreviewContextV1 } from '@forgecrade/contracts'
import { previewDigest } from '@forgecrade/domain'
import type { CaseId } from './fixture.js'

const selectPath = 'src/select.mjs'
const summaryPath = 'src/summary.mjs'
const selectTest = 'test/select.test.mjs'
const summaryTest = 'test/summary.test.mjs'
const cliPath = 'cli.mjs'
const cliTest = 'test/cli.test.mjs'

const q1Select = `export function select(jobs, status) {
  return status === undefined ? jobs : jobs.filter(job => job.status === status)
}
`
const q2Select = `export function select(jobs, owner) {
  return owner === undefined ? jobs : jobs.filter(job => job.owner === owner)
}
`
const legacy = `export function ids(jobs) {
  return jobs.map(({ id }) => id)
}
`
const q1Summary =
  legacy +
  `
export function summarize(jobs) {
  return { ids: ids(jobs), minutes: jobs.reduce((sum, job) => sum + job.minutes, 0) }
}
`
const q2Summary =
  legacy +
  `
export function tally(jobs) {
  const counts = { open: 0, done: 0 }
  for (const { status } of jobs) counts[status]++
  return counts
}
`
const cli = (filter: string, result: string, extra = '') => `import { readFileSync } from 'node:fs'
import { select } from './src/select.mjs'
import { ids, ${result} } from './src/summary.mjs'

const jobs = JSON.parse(readFileSync(0, 'utf8'))
const args = process.argv.slice(2)
const [flag, value] = args
if (args.length === 0) {
  for (const id of ids(select(jobs))) console.log(id)
} else if (args.length !== 2 || flag !== '${filter}' || !value${extra}) {
  process.stderr.write('usage\\n')
  process.exitCode = 2
} else {
  console.log(JSON.stringify(${result}(select(jobs, value))))
}
`

export function codaPlan(context: PreviewContextV1, caseId: CaseId) {
  const first = caseId === 'q1' ? 'select' : 'by-owner'
  const second = caseId === 'q1' ? 'sum' : 'count'
  const third = caseId === 'q1' ? 'wire' : 'owner-cli'
  const feature = caseId === 'q1' ? 'status' : 'owner'
  return PlanV1.parse({
    version: 1,
    runId: context.runId,
    revision: context.revision,
    case: context.case,
    policyDigest: context.policyDigest,
    limits: context.limits,
    nodes: [
      {
        id: first,
        needs: [],
        reads: [],
        writes: [selectPath, selectTest],
        criteria: [feature],
        checkIds: ['unit'],
      },
      {
        id: second,
        needs: caseId === 'q1' ? [] : [first],
        reads: caseId === 'q1' ? [] : [selectPath],
        writes: [summaryPath, summaryTest],
        criteria: ['empty'],
        checkIds: ['unit'],
      },
      {
        id: third,
        needs: caseId === 'q1' ? [first, second] : [second],
        reads: [selectPath, summaryPath],
        writes: [cliPath, cliTest],
        criteria: ['legacy', 'usage', feature],
        checkIds: ['cli'],
      },
    ],
  })
}

export function codaTape(repo: string, plan: PlanV1, caseId: CaseId) {
  const base = (path: string) => readFileSync(join(repo, path), 'utf8')
  const select = caseId === 'q1' ? q1Select : q2Select
  const summary = caseId === 'q1' ? q1Summary : q2Summary
  const edit = (path: string, text: string) => ({ path, before: previewDigest(base(path)), text })
  const selectSuite =
    base(selectTest) +
    `
test('filter preserves input order', () => {
  const jobs = [{ id: 'b', status: 'done', owner: 'Teo' }, { id: 'a', status: 'open', owner: 'Lia' }]
  assert.deepEqual(select(jobs, '${caseId === 'q1' ? 'open' : 'Lia'}'), [jobs[1]])
})
`
  const summarySuite =
    base(summaryTest) +
    `
test('empty result', async () => {
  const module = await import('../src/summary.mjs')
  assert.deepEqual(module.${caseId === 'q1' ? 'summarize' : 'tally'}([]), ${
    caseId === 'q1' ? '{ ids: [], minutes: 0 }' : '{ open: 0, done: 0 }'
  })
})
`
  const cliSuite =
    base(cliTest) +
    `
test('filtered empty output', () => {
  const { status, stdout, stderr } = spawnSync(process.execPath, [
    'cli.mjs', ${caseId === 'q1' ? "'--status', 'open'" : "'--owner', 'Lia'"},
  ], { input: '[]', encoding: 'utf8' })
  assert.equal(status, 0)
  assert.equal(stderr, '')
  assert.deepEqual(JSON.parse(stdout), ${
    caseId === 'q1' ? '{ ids: [], minutes: 0 }' : '{ open: 0, done: 0 }'
  })
})
`
  const edits = [
    [edit(selectPath, select), edit(selectTest, selectSuite)],
    [edit(summaryPath, summary), edit(summaryTest, summarySuite)],
    [
      edit(
        cliPath,
        caseId === 'q1'
          ? cli('--status', 'summarize', " || !['open', 'done'].includes(value)")
          : cli('--owner', 'tally'),
      ),
      edit(cliTest, cliSuite),
    ],
  ]
  const produced = new Map([
    [selectPath, select],
    [summaryPath, summary],
  ])
  return ExecutionTapeV1.parse({
    version: 1,
    nodes: plan.nodes.map((node, index) => ({
      nodeId: node.id,
      reads: node.reads.map((path) => ({
        path,
        digest: previewDigest(produced.get(path) ?? base(path)),
      })),
      edits: edits[index],
    })),
  })
}
