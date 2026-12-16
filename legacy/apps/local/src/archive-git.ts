import { privateBranch } from './pilot-base.js'
import { spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { original } from './format-git.js'
import { PlanTurn } from '@forgecrade/contracts'
import { directory, env, ensure, gitOptions } from '@forgecrade/runtime'

// Offline capture and isolated restore process only. No checkout, filters, hooks,
// local clone, remotes, object alternates or traversal of registered user projects.
const sha = PlanTurn.shape.inputSha
function git(repo: string, args: string[], input?: string | Buffer) {
  const out = spawnSync('/usr/bin/git', [...gitOptions, ...args], {
    cwd: directory(repo),
    env: { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' },
    input,
    timeout: 5000,
    killSignal: 'SIGKILL',
    maxBuffer: 4 * 1024 * 1024,
  })
  ensure(out.status === 0 && !out.error)
  return out.stdout
}
export type History = {
  area: string
  base: string
  commits: string[]
  refs: Record<string, string>
  held?: { id: string; input: string; commit: string; task: string; number: number }[]
  published?: string
}
function verify(repo: string, h: History, restored = false) {
  for (const [name, id] of Object.entries(h.refs)) {
    if (!restored && name === h.published) continue
    // Minutes permits subsequent commits on the original draft. Validate
    // ancestry but only ever pack the recorded base and its requested tips.
    if (!restored && h.area === 'minutes' && name === 'refs/heads/main') {
      original(repo, h.base, true)
      continue
    }
    ensure(
      git(repo, [
        'for-each-ref',
        '--format=%(refname) %(objectname) %(symref)',
        name,
      ]).toString() ===
        name + ' ' + id + ' \n',
    )
  }
  for (const a of h.held ?? []) {
    ensure(
      git(repo, ['show', '-s', '--format=%P%n%s', a.commit]).toString() ===
        a.input + '\n' + a.task + ' ' + a.number + ' ' + a.id + '\n',
    )
  }
  for (const id of new Set(h.commits)) {
    ensure(git(repo, ['cat-file', '-t', sha.parse(id)]).toString() === 'commit\n')
    ensure(git(repo, ['merge-base', '--is-ancestor', h.base, id]).length === 0)
  }
}
function owned(root: string, h: History) {
  const repo = directory(join(root, h.area, 'repo'))
  const metadata = directory(join(repo, '.git'))
  directory(join(metadata, 'objects'))
  ensure(
    !existsSync(join(metadata, 'objects/info/alternates')) &&
      !existsSync(join(metadata, 'commondir')),
  )
  ensure(git(repo, ['rev-parse', '--absolute-git-dir']).toString().trimEnd() === metadata)
  return repo
}
// A crash may leave an attempt ref before the journal records the result.
// Retain it as uncertain evidence, never turn it into a successful job.
export function unfinished(root: string, h: History, attempt: string) {
  const repo = owned(root, h)
  const name = 'refs/forgecrade/attempts/' + attempt
  const value = git(repo, ['for-each-ref', '--format=%(objectname)', name]).toString().trim()
  return value ? sha.parse(value) : undefined
}
export function archiveGit(root: string, h: History) {
  const repo = owned(root, h)
  verify(repo, h)
  // Explicit closure down to the pinned base, even for an originally shallow seed.
  const ids = new Set<string>()
  const parents = git(
    repo,
    ['rev-list', '--max-count=129', '--stdin'],
    [...new Set(h.commits), '^' + h.base].join('\n') + '\n',
  )
    .toString()
    .trim()
    .split('\n')
    .filter(Boolean)
  ensure(parents.length <= 128)
  for (const id of new Set([h.base, ...parents])) {
    ids.add(sha.parse(id))
    const rows = git(repo, ['ls-tree', '-r', '-t', id]).toString().trimEnd().split('\n')
    ensure(rows.length <= 16)
    for (const row of rows) {
      const match =
        /^100644 blob ([a-f0-9]{40})\t(README\.md|(?:format|index|label)(?:\.test)?\.mjs|(?:net|tax|total|summary)\.txt)$/.exec(
          row,
        )
      ids.add(sha.parse(match?.[1]))
    }
    ids.add(sha.parse(git(repo, ['show', '-s', '--format=%T', id]).toString().trim()))
  }
  return git(
    repo,
    ['pack-objects', '--stdout', '--no-reuse-delta', '--threads=1'],
    [...ids].join('\n') + '\n',
  )
}
export function restoreGit(root: string, h: History, pack: Buffer) {
  const repo = join(root, h.area, 'repo.git')
  mkdirSync(repo, { recursive: true, mode: 0o700 })
  git(repo, [
    'init',
    '-q',
    '--bare',
    '--template=',
    '-b',
    h.area.startsWith('workflows/') ? privateBranch(h.base) : 'main',
    '--object-format=sha1',
  ])
  git(repo, ['index-pack', '--stdin'], pack)
  if (git(repo, ['cat-file', 'commit', h.base]).toString().split('\n')[1]?.startsWith('parent '))
    writeFileSync(join(repo, 'shallow'), h.base + '\n', { flag: 'wx', mode: 0o600, flush: true })
  const refs = { ...h.refs }
  for (const id of new Set(h.commits)) refs['refs/forgecrade/history/' + id] = sha.parse(id)
  git(
    repo,
    ['update-ref', '--stdin'],
    Object.entries(refs)
      .map(([name, id]) => 'create ' + name + ' ' + id + '\n')
      .join(''),
  )
  git(repo, ['fsck', '--strict', '--full', '--no-dangling'])
  verify(repo, h, true)
}
