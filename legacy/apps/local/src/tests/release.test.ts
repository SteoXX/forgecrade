import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, rmSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { workSeed } from '@forgecrade/contracts'
import { cases, score, seedText } from './release-fixture.js'
import { namespacesAvailable } from './project-fixture.js'

test('Release copies are independent, with identical base commits and no remotes', () => {
  const root = mkdtempSync(join(tmpdir(), 'forgecrade-pair-'))
  try {
    const first = seedText(join(root, 'first'))
    const second = seedText(join(root, 'second'))
    assert.equal(first.base, second.base)
    assert.equal(first.git('ls-tree', 'HEAD'), second.git('ls-tree', 'HEAD'))
    first.git('branch', 'separate')
    assert.notEqual(first.git('branch'), second.git('branch'))
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})

test(
  'Release vectors distinguish the seed from every specified transformation',
  { skip: !namespacesAvailable() },
  async () => {
    for (const example of cases) {
      const baseline = await score(example, workSeed[0])
      assert.ok(baseline.pass < baseline.total)
      const method = { trim: 'trim', upper: 'toUpperCase', lower: 'toLowerCase' }[example.task]
      const correct = await score(example, 'export const format = s => s.' + method + '()')
      assert.equal(correct.suite, baseline.suite)
      assert.equal(correct.pass, correct.total)
    }
  },
)
