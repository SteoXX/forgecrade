import { appendFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { files, git, type CaseId } from './fixture.js'

export function commit(repo: string) {
  git(repo, 'add', '--', ...files)
  git(repo, 'commit', '--quiet', '-m', 'Coda synthetic control')
  return git(repo, 'rev-parse', 'HEAD')
}

export function positive(repo: string, caseId: CaseId, wrongOrder = false) {
  const q1 = caseId === 'q1'
  const flag = q1 ? '--status' : '--owner'
  const prop = q1 ? 'status' : 'owner'
  const summary = q1 ? 'minutes' : 'counts'
  const append = (file: string, text: string) => appendFileSync(join(repo, file), text)
  writeFileSync(
    join(repo, 'cli.mjs'),
    `import { readFileSync } from 'node:fs'
import { select } from './src/select.mjs'
import { ids, ${summary} } from './src/summary.mjs'

const jobs = JSON.parse(readFileSync(0, 'utf8'))
const args = process.argv.slice(2)
const [flag, value] = args
if (args.length === 0) {
  for (const id of ids(select(jobs))) console.log(id)
} else if (args.length !== 2 || flag !== '${flag}' || ${q1 ? "!(value === 'open' || value === 'done')" : '!value'}) {
  console.error('usage')
  process.exitCode = 2
} else {
  const filtered = select(jobs, value)
  console.log(JSON.stringify(${q1 ? '{ ids: ids(filtered)' + (wrongOrder ? '.sort()' : '') + ', minutes: minutes(filtered) }' : 'counts(filtered)'}))
}
`,
  )
  writeFileSync(
    join(repo, 'src/select.mjs'),
    `export function select(jobs, value) {
  return value === undefined ? jobs : jobs.filter(job => job.${prop} === value)
}
`,
  )
  append(
    'src/summary.mjs',
    q1
      ? '\nexport function minutes(jobs) { return jobs.reduce((sum, job) => sum + job.minutes, 0) }\n'
      : '\nexport function counts(jobs) {\n  const result = { open: 0, done: 0 }\n  for (const job of jobs) result[job.status]++\n  return result\n}\n',
  )
  append(
    'test/select.test.mjs',
    `
test('selects by ${prop}', () => {
  const job = { id: 'a', owner: 'Gio', status: 'open', minutes: 3 }
  assert.deepEqual(select([job], '${q1 ? 'open' : 'Gio'}'), [job])
  assert.deepEqual(select([job], '${q1 ? 'done' : 'gio'}'), [])
})
`,
  )
  append(
    'test/summary.test.mjs',
    `
import { ${summary} } from '../src/summary.mjs'
test('summarizes selection', () => {
  const jobs = [{ id: 'a', owner: 'Gio', status: 'open', minutes: 3 }]
  assert.deepEqual(${summary}(jobs), ${q1 ? '3' : '{ open: 1, done: 0 }'})
})
`,
  )
  append(
    'test/cli.test.mjs',
    `
test('filtered result', () => {
  const result = spawnSync(process.execPath, ['cli.mjs', '${flag}', '${q1 ? 'open' : 'Gio'}'], {
    input: JSON.stringify([{ id: 'b', owner: 'Gio', status: 'open', minutes: 3 }]),
    encoding: 'utf8',
  })
  assert.equal(result.status, 0)
  assert.equal(result.stderr, '')
  assert.deepEqual(JSON.parse(result.stdout), ${q1 ? "{ ids: ['b'], minutes: 3 }" : '{ open: 1, done: 0 }'})
})
`,
  )
  return commit(repo)
}
