import { createHash } from 'node:crypto'
import { fileURLToPath } from 'node:url'
import { execFile, spawnSync } from 'node:child_process'
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  writeFileSync,
  mkdtempSync,
  rmSync,
} from 'node:fs'
import { join } from 'node:path'
import { formatRef, PlanTurn } from '@forgecrade/contracts'
import { directory, ensure, env, gitOptions, regular } from '@forgecrade/runtime'

const files = ['format.mjs', 'format.test.mjs']
const seed = [
  'export function formatMinutes(minutes) { return String(minutes) }\n',
  '// Add regression tests here.\n',
]
const identity = ['-c', 'user.name=Minutes', '-c', 'user.email=minutes@example.invalid']
const sha = PlanTurn.shape.inputSha
function git(
  cwd: string,
  args: string[],
  input?: string,
  extra: NodeJS.ProcessEnv = {},
  raw = false,
) {
  const result = spawnSync('/usr/bin/git', [...gitOptions, ...identity, ...args], {
    cwd: directory(cwd),
    input,
    env: { ...env, ...extra, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' },
    encoding: 'utf8',
    timeout: 5000,
    maxBuffer: 65536,
  })
  ensure(!result.error && result.status === 0)
  return raw ? result.stdout : result.stdout.trimEnd()
}

export function register(root: string) {
  const repo = join(root, 'repo')
  mkdirSync(repo, { mode: 0o700 })
  git(repo, ['init', '-q', '--template=', '--object-format=sha1', '-b', 'main'])
  for (const [i, name] of files.entries())
    writeFileSync(join(repo, name), seed[i] ?? '', { flag: 'wx' })
  git(repo, ['add', ...files])
  git(repo, ['commit', '-qm', 'Minutes seed'])
  // The original has a local edit deliberately absent from every agent checkout.
  writeFileSync(join(repo, 'format.mjs'), seed[0] + '// Local draft\n')
  return sha.parse(git(repo, ['rev-parse', 'HEAD']))
}
export function original(repo: string, base: string) {
  directory(join(repo, '.git'))
  ensure(
    git(repo, ['rev-parse', '--show-toplevel']) === repo &&
      git(repo, ['symbolic-ref', 'HEAD']) === 'refs/heads/main' &&
      git(repo, ['rev-parse', 'HEAD']) === base &&
      git(repo, ['remote']) === '' &&
      git(repo, ['status', '--porcelain', '--ignored', '--untracked-files=all']) ===
        ' M format.mjs',
  )
  regular(join(repo, 'format.mjs'), seed[0] + '// Local draft\n')
  regular(join(repo, 'format.test.mjs'), seed[1] ?? '')
}
export function verifyTree(
  repo: string,
  path: string,
  branch: string,
  base: string,
  write: boolean,
) {
  ensure(
    git(path, ['rev-parse', '--show-toplevel']) === path &&
      git(path, ['rev-parse', '--path-format=absolute', '--git-common-dir']) ===
        join(repo, '.git') &&
      git(path, ['symbolic-ref', 'HEAD']) === 'refs/heads/' + branch &&
      git(path, ['rev-parse', 'HEAD']) === base,
  )
  ensure(readdirSync(path).sort().join(',') === '.git,' + files.join(','))
  for (const name of files) {
    const stat = lstatSync(join(path, name))
    ensure(
      stat.isFile() &&
        stat.nlink === 1 &&
        stat.size > 0 &&
        stat.size <= 6000 &&
        (stat.mode & 0o111) === 0,
    )
  }
  ensure(
    git(path, ['status', '--porcelain', '--ignored', '--untracked-files=all']) ===
      (write ? ' M format.mjs\n M format.test.mjs' : ''),
  )
}

export function verifyCandidate(path: string, base: string, commit: string, diff: string) {
  ensure(git(path, ['rev-list', '--parents', '-1', commit]) === commit + ' ' + base)
  ensure(git(path, ['diff', '--name-only', base, commit]) === files.join('\n'))
  ensure(git(path, ['diff', '--no-ext-diff', '--no-color', base, commit]) === diff)
  for (const name of files)
    regular(join(path, name), git(path, ['show', commit + ':' + name], undefined, {}, true))
}

export function candidate(root: string, path: string, base: string) {
  // A private index leaves the implementer's HEAD and real index at the immutable input.
  const stage = mkdtempSync(join(root, '.index-'))
  try {
    const time = git(path, ['show', '-s', '--format=%cI', base])
    const extra = {
      GIT_INDEX_FILE: join(stage, 'index'),
      GIT_AUTHOR_DATE: time,
      GIT_COMMITTER_DATE: time,
    }
    const run = (...args: string[]) => git(path, args, undefined, extra)
    run('read-tree', base)
    run('add', '--', ...files)
    const tree = sha.parse(run('write-tree'))
    const commit = sha.parse(
      run('commit-tree', tree, '-p', base, '-m', 'Implement minute formatting and tests'),
    )
    ensure(run('diff', '--name-only', base, commit) === files.join('\n'))
    const diff = run('diff', '--no-ext-diff', '--no-color', base, commit)
    ensure(!/[^\x20-\x7e\n\t]/u.test(diff) && !diff.includes('Binary files'))
    return { candidate: commit, diff }
  } finally {
    rmSync(stage, { recursive: true, force: true })
  }
}

const acceptance = `import assert from 'node:assert/strict'
import {formatMinutes} from './format.mjs'
for(let m=0;m<6000;m++){
 const pad=n=>String(n).padStart(2,'0')
 assert.equal(formatMinutes(m),pad(Math.floor(m/60))+':'+pad(m%60))
}`
export async function runTests(repo: string, commit: string, signal?: AbortSignal) {
  const stage = mkdtempSync(join(repo, '..', '.tests-'))
  try {
    for (const name of files)
      writeFileSync(
        join(stage, name),
        git(repo, ['show', commit + ':' + name], undefined, {}, true),
        { flag: 'wx' },
      )
    writeFileSync(join(stage, 'acceptance.mjs'), acceptance, { flag: 'wx' })
    const run = (args: string[]) =>
      new Promise<{ status: number; stdout: string }>((resolve) => {
        signal?.throwIfAborted()
        execFile(
          '/usr/bin/bwrap',
          [
            '--die-with-parent',
            '--unshare-all',
            '--new-session',
            '--clearenv',
            '--ro-bind',
            '/usr',
            '/usr',
            '--symlink',
            'usr/bin',
            '/bin',
            '--symlink',
            'usr/lib',
            '/lib',
            '--symlink',
            'usr/lib64',
            '/lib64',
            '--dev',
            '/dev',
            '--proc',
            '/proc',
            '--ro-bind',
            stage,
            '/check',
            '--chdir',
            '/check',
            '/usr/bin/prlimit',
            '--cpu=4',
            '--as=2147483648',
            '--nproc=1024',
            '--',
            '/usr/bin/node',
            ...args,
          ],
          {
            cwd: stage,
            env,
            encoding: 'utf8',
            signal,
            timeout: 8000,
            killSignal: 'SIGKILL',
            maxBuffer: 65536,
          },
          (error, stdout) =>
            resolve({
              status: error ? (typeof error.code === 'number' ? error.code : -1) : 0,
              stdout,
            }),
        ).stdin?.end()
      })
    const test = await run(['--test', 'format.test.mjs'])
    const summary =
      test.stdout?.split('\n').filter((line) => /^# (tests|pass|fail) \d{1,4}$/.test(line)) ?? []
    const tests = summary.some((line) => /^# pass [1-9]/.test(line))
    const check = test.status === 0 && tests ? await run(['acceptance.mjs']) : null
    return { exit: test.status ?? -1, output: summary.join(' · '), accepted: check?.status === 0 }
  } finally {
    rmSync(stage, { recursive: true, force: true })
  }
}
export function publish(
  repo: string,
  run: string,
  base: string,
  commit: string,
  expiresAt: number,
  fd: number,
) {
  ensure(!existsSync(join(repo, '.git', formatRef)))
  const updates = [
    'verify refs/heads/main ' + base,
    'verify refs/heads/factory/' + run + '/minutes ' + base,
    'verify refs/heads/factory/' + run + '/inspect ' + commit,
    'create ' + formatRef + ' ' + commit,
  ].join('\n')
  ensure(Date.now() < expiresAt)
  const script = fileURLToPath(new URL('../../../scripts/publish-invoice.py', import.meta.url))
  // Exit status alone cannot prove delivery. The caller observes Git even after a timeout.
  spawnSync('/usr/bin/python3', [script], {
    cwd: directory(repo),
    env,
    timeout: 5000,
    stdio: ['pipe', 'ignore', 'ignore', fd],
    input: JSON.stringify({
      project: 'minutes',
      gate: run,
      options: [...gitOptions, ...identity],
      updates,
      expiresAt,
      snapshot: [],
    }),
  })
}
function object(repo: string, kind: 'commit' | 'tree' | 'blob', id: string) {
  const result = spawnSync('/usr/bin/git', [...gitOptions, 'cat-file', kind, sha.parse(id)], {
    cwd: directory(repo),
    env: { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' },
    timeout: 5000,
    maxBuffer: 65536,
  })
  ensure(!result.error && result.status === 0)
  const bytes = result.stdout
  ensure(
    createHash('sha1')
      .update(kind + ' ' + bytes.length + '\0')
      .update(bytes)
      .digest('hex') === id,
  )
  return bytes
}

export function withStableDeliveryRef(
  repo: string,
  run: string,
  commit: string,
  readObjects: () => void,
) {
  const checkRef = () =>
    ensure(
      git(repo, ['for-each-ref', '--format=%(refname) %(objectname) %(symref)', formatRef]) ===
        formatRef + ' ' + commit &&
        git(repo, ['reflog', 'show', '--format=%H %gs', formatRef]) === commit + ' Minutes ' + run,
    )

  checkRef()
  readObjects()
  // The ref or its attribution could have changed while we read the objects.
  checkRef()
}

export function confirm(repo: string, run: string, commit: string, base: string) {
  withStableDeliveryRef(repo, run, commit, () => {
    const header = object(repo, 'commit', commit).toString('utf8').split('\n')
    ensure(header[1] === 'parent ' + base && header[2]?.startsWith('author ') === true)
    const tree = sha.parse(/^tree ([0-9a-f]{40})$/.exec(header[0] ?? '')?.[1])
    object(repo, 'tree', tree)
    const entries = git(repo, ['ls-tree', tree]).split('\n')
    ensure(entries.length === files.length)
    for (const [index, name] of files.entries()) {
      const match = /^100644 blob ([0-9a-f]{40})\t(.+)$/.exec(entries[index] ?? '')
      ensure(match?.[2] === name)
      object(repo, 'blob', sha.parse(match?.[1]))
    }
  })
}
