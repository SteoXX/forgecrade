import { spawnSync } from 'node:child_process'
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  realpathSync,
  writeFileSync,
} from 'node:fs'
import { join } from 'node:path'
import { evidenceText, FixtureDiff, TaskBinding, taskScope } from '@forgecrade/contracts'

const seed = 'Synthetic project for Forgecrade.\n'
export const gitOptions = [
  '-c',
  'core.hooksPath=/dev/null',
  '-c',
  'core.fsmonitor=false',
  '-c',
  'core.attributesFile=/dev/null',
  '-c',
  'core.autocrlf=false',
]
export const env = {
  PATH: '/usr/bin:/bin',
  GIT_CONFIG_NOSYSTEM: '1',
  GIT_CONFIG_GLOBAL: '/dev/null',
  GIT_TERMINAL_PROMPT: '0',
  GIT_ALLOW_PROTOCOL: '',
  GIT_OPTIONAL_LOCKS: '0',
  LC_ALL: 'C',
}
export function ensure(ok: boolean) {
  if (!ok) throw new Error('Unverified synthetic checkout')
}
export function directory(path: string) {
  ensure(realpathSync(path) === path && lstatSync(path).isDirectory())
  return path
}
export function regular(path: string, content: string) {
  const info = lstatSync(path)
  ensure(
    info.isFile() &&
      info.nlink === 1 &&
      info.size === Buffer.byteLength(content) &&
      readFileSync(path).equals(Buffer.from(content, 'utf8')),
  )
}

export class ToyRepository {
  readonly repo: string
  readonly trees: string
  constructor(
    readonly root: string,
    private readonly signal?: AbortSignal,
  ) {
    directory(root)
    this.repo = join(root, 'repo')
    this.trees = join(root, 'state/worktrees/repo')
  }
  #run(cwd: string, program: string, args: string[], status = 0) {
    this.signal?.throwIfAborted()
    const result = spawnSync(program, args, {
      cwd: directory(cwd),
      env,
      encoding: 'utf8',
      timeout: 5000,
      maxBuffer: 65536,
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    ensure(!result.error && result.status === status)
    return result.stdout
  }
  #git(cwd: string, ...args: string[]) {
    return this.#run(cwd, 'git', [...gitOptions, ...args]).trimEnd()
  }
  // Provisioning owns only a newly created, fixed directory. An incomplete seed fails closed.
  provision() {
    if (!existsSync(this.repo)) {
      mkdirSync(this.repo, { mode: 0o700 })
      this.#git(this.repo, 'init', '--template=', '--object-format=sha1', '-q', '-b', 'main')
      writeFileSync(join(this.repo, 'README.md'), seed, { flag: 'wx' })
      this.#git(this.repo, 'add', 'README.md')
      this.#git(
        this.repo,
        '-c',
        'user.name=Fixture',
        '-c',
        'user.email=fixture@example.invalid',
        'commit',
        '-qm',
        'seed',
      )
    }
    return this.original()
  }
  #checkout(path: string, branch: string) {
    const git = (...args: string[]) => this.#git(path, ...args)
    ensure(
      git('rev-parse', '--show-toplevel') === path &&
        git('rev-parse', '--path-format=absolute', '--git-common-dir') ===
          join(this.repo, '.git') &&
        git('branch', '--show-current') === branch &&
        git('remote') === '' &&
        git('ls-tree', '-r', '--name-only', 'HEAD') === 'README.md',
    )
    regular(join(path, 'README.md'), seed)
    return {
      sha: git('rev-parse', 'HEAD'),
      status: git('status', '--porcelain', '--untracked-files=all', '--ignored'),
    }
  }
  original() {
    directory(this.repo)
    directory(join(this.repo, '.git'))
    const { sha, status } = this.#checkout(this.repo, 'main')
    ensure(status === '' && /^[a-f0-9]{40}$/.test(sha) && readdirSync(this.repo).length === 2)
    return sha
  }
  assertReady(sha: string) {
    ensure(this.original() === sha && this.#trees().length === 1)
  }
  #trees() {
    return this.#git(this.repo, 'worktree', 'list', '--porcelain')
      .split('\n')
      .filter((line) => line.startsWith('worktree '))
  }
  createFixtureTree(sha: string, name: string) {
    TaskBinding.shape.worktree.parse(name)
    this.assertReady(sha)
    for (const dir of [join(this.root, 'state'), join(this.root, 'state/worktrees'), this.trees]) {
      if (!existsSync(dir)) mkdirSync(dir, { mode: 0o700 })
      directory(dir)
    }
    const path = join(this.trees, name)
    ensure(!existsSync(path))
    this.#git(this.repo, 'worktree', 'add', '-qb', taskScope.branch, path, sha)
    return directory(path)
  }
  verify(sha: string, name: string, artifact: 'required' | 'optional' = 'required') {
    const path = directory(join(this.trees, TaskBinding.shape.worktree.parse(name)))
    const trees = this.#trees()
    ensure(this.original() === sha && trees.length === 2 && trees.includes('worktree ' + path))
    const result = this.#checkout(path, taskScope.branch)
    ensure(result.sha === sha)
    const entries = readdirSync(path)
    if (
      artifact === 'optional' &&
      result.status === '' &&
      entries.length === 2 &&
      !entries.includes('evidence.txt')
    )
      return path
    ensure(result.status === '?? evidence.txt' && entries.length === 3)
    const file = join(path, 'evidence.txt')
    const info = lstatSync(file)
    ensure(info.isFile() && info.nlink === 1 && info.size <= 256 && (info.mode & 0o111) === 0)
    return path
  }
  test(sha: string, name: string) {
    const path = this.verify(sha, name)
    // Run only the trusted read-only assertion, never scripts from a worktree.
    this.#run(path, process.execPath, [
      '--input-type=commonjs',
      '-e',
      "require('node:assert/strict').equal(require('node:fs').readFileSync('evidence.txt','utf8'),process.argv[1])",
      evidenceText,
    ])
  }
  diff(sha: string, name: string) {
    const path = this.verify(sha, name)
    regular(join(path, 'evidence.txt'), evidenceText)
    return FixtureDiff.parse(
      this.#run(
        path,
        'git',
        [
          ...gitOptions,
          'diff',
          '--no-index',
          '--no-ext-diff',
          '--no-textconv',
          '--no-color',
          '--full-index',
          '--',
          '/dev/null',
          'evidence.txt',
        ],
        1,
      ),
    )
  }
}
