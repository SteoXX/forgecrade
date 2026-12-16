import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { join } from 'node:path'
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs'
import { T3Turns, regular } from '@forgecrade/runtime'
import { workFiles } from '@forgecrade/contracts'
import { t3Session } from '../t3-session.js'
import { catalogBase, catalogTree } from '../work-git.js'
import { blob, git, seed, verifyCatalog, confirmTurns } from './catalog.js'
import { scoreCatalog } from './catalog-check.js'

const prompt = [
  'Implement the shared string formatter for a library API and search UI. Export format(value) from index.mjs.',
  'Remove outer whitespace only, then convert letters to uppercase with JavaScript semantics. Preserve all internal whitespace and punctuation.',
  'Write regression tests in index.test.mjs using node:test and node:assert/strict, including accented letters.',
  'Only those two existing files may be written. Use direct shell redirection in place. No temporary files, Git, installs or remote services.',
  'Read both files back to confirm the edits. Tests run separately. Reply only DONE.',
].join('\n')

// Same pinned transport and two-file scope, one author, no scheduler or second
// inference. A candidate in the comparison copy is not a delivery to main.
export async function solo(root: string, live: boolean) {
  mkdirSync(root)
  const { base, repo, intact, tree } = seed(join(root, 'repo'))
  assert.equal(base, catalogBase)
  assert.equal(tree, catalogTree)
  const lifetime = new AbortController()
  const signal = AbortSignal.any([lifetime.signal, AbortSignal.timeout(180000)])
  const id = randomUUID()
  const branch = 'factory/' + id + '/solo'
  const start = performance.now()
  let path = join(root, 'peer')
  let turnMs: number | undefined
  const verify = (dir: string, name: string, sha: string) => {
    assert.equal(name, branch)
    assert.equal(sha, base)
    assert.equal(git(dir, 'symbolic-ref', 'HEAD'), 'refs/heads/' + branch)
    assert.equal(git(dir, 'rev-parse', 'HEAD'), base)
    assert.equal(
      git(dir, 'rev-parse', '--path-format=absolute', '--git-common-dir'),
      join(repo, '.git'),
    )
    assert.equal(
      git(dir, 'status', '--porcelain', '--ignored', '--untracked-files=all'),
      ' M index.mjs\n M index.test.mjs',
    )
    verifyCatalog(dir)
  }
  try {
    if (live) {
      const session = t3Session(join(root, id), root, lifetime.signal, 'solo')
      const turns = new T3Turns(root, session, signal, verify)
      const binding = {
        version: 1,
        key: id + '-solo',
        sha: base,
        model: 'gpt-6-luna',
        dispatchVersion: 2,
      } as const
      const result = await turns.result(binding, prompt, signal, false, () => ({
        token: 1,
        expiresAt: Date.now() + 8000,
      }))
      assert.deepEqual(turns.stored(binding), result)
      assert.equal(result.output, 'DONE')
      confirmTurns(root, 1)
      turnMs = result.turn.completedAt - result.turn.startedAt
      path = join(session.worktrees, result.turn.worktree)
    } else {
      git(repo, 'worktree', 'add', '-qb', branch, path, base)
      writeFileSync(
        join(path, 'index.mjs'),
        'export function format(value){return value.trim().toUpperCase()}\n',
      )
      writeFileSync(
        join(path, 'index.test.mjs'),
        "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {format} from './index.mjs'\ntest('labels',()=>assert.equal(format('  città  blu '),'CITTÀ  BLU'))\n",
      )
    }
    lifetime.abort()
    verify(path, branch, base)
    for (const name of workFiles) {
      const bytes = readFileSync(join(path, name))
      assert.ok(bytes.length > 0 && bytes.length <= 8192)
      regular(join(path, name), bytes.toString())
    }
    git(path, 'add', '--', ...workFiles)
    const candidate = git(
      path,
      'commit-tree',
      git(path, 'write-tree'),
      '-p',
      base,
      '-m',
      'Catalog labels',
    )
    for (const name of workFiles)
      regular(
        join(path, name),
        blob(repo, git(repo, 'rev-parse', candidate + ':' + name)).toString(),
      )
    git(repo, 'update-ref', 'refs/forgecrade/attempts/' + id, candidate, '')
    const score = await scoreCatalog(repo, candidate, AbortSignal.timeout(30000))
    return {
      arm: live ? 'codex-single' : 'peer-single',
      base,
      candidate,
      turnMs,
      elapsedMs: Math.round(performance.now() - start),
      ...score,
    }
  } finally {
    lifetime.abort()
    intact(branch)
    assert.equal(git(repo, 'for-each-ref', 'refs/forgecrade/private'), '')
  }
}
