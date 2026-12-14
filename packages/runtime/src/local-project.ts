import { createHash } from 'node:crypto'
import { spawnSync } from 'node:child_process'
import { existsSync, statSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs'
import { join, sep, resolve, isAbsolute } from 'node:path'
import { tmpdir } from 'node:os'
import { LocalBranch, Registration, type IntakeRun, type CheckResult } from '@forgecrade/contracts'
import { directory, env, gitOptions, ensure } from './toy.js'
import { runNode } from './node-check.js'

function fingerprint(...paths: string[]) {
  const hash = createHash('sha256')
  for (const path of paths) {
    const info = statSync(directory(path), { bigint: true })
    hash.update(JSON.stringify([path, String(info.dev), String(info.ino)]))
  }
  return hash.digest('hex')
}
function git(repo: string, ...args: string[]) {
  const result = spawnSync('/usr/bin/git', [...gitOptions, ...args], {
    cwd: directory(repo),
    env: { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' },
    maxBuffer: 262144,
    timeout: 4000,
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  ensure(!result.error && result.status === 0)
  return result.stdout
}

export class LocalProjects {
  readonly scope: string
  constructor(
    readonly root: string,
    private readonly application: string,
  ) {
    ensure(isAbsolute(root) && resolve(root) === root && root !== sep)
    this.scope = fingerprint(root)
  }
  inspect(name: string, expected?: string) {
    ensure(fingerprint(this.root) === this.scope)
    const repo = directory(join(this.root, Registration.shape.name.parse(name)))
    ensure(this.application !== repo && !this.application.startsWith(repo + sep))
    const metadata = join(repo, '.git')
    const identity = fingerprint(repo, metadata, join(metadata, 'objects'))
    ensure(!expected || expected === identity)
    ensure(
      !existsSync(join(metadata, 'commondir')) &&
        !existsSync(join(metadata, 'objects/info/alternates')),
    )
    ensure(
      git(repo, 'rev-parse', '--show-toplevel').toString().trimEnd() === repo &&
        git(repo, 'rev-parse', '--absolute-git-dir').toString().trimEnd() === metadata,
    )
    return { repo, identity }
  }
  branches(repo: string) {
    const rows = git(
      repo,
      'for-each-ref',
      '--format=%(refname:strip=2)%00%(objectname)%00%(objecttype)%00%(symref)',
      'refs/heads/',
    )
      .toString()
      .trimEnd()
    if (!rows) return []
    const branches = rows.split('\n').flatMap((line) => {
      const [branch, sha, type, symbolic] = line.split('\0')
      if (type !== 'commit' || symbolic !== '' || !sha) return []
      const value = LocalBranch.safeParse({ branch, sha, node: false })
      if (!value.success) return []
      return [value.data]
    })
    // One batch of object metadata, never read manifests from the working directory.
    if (!branches.length) return []
    const query = branches.flatMap(({ sha }) => [sha + ':package.json', sha + ':index.mjs'])
    const info = spawnSync(
      '/usr/bin/git',
      [...gitOptions, 'cat-file', '--batch-check=%(objecttype)'],
      {
        cwd: directory(repo),
        env: { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' },
        maxBuffer: 524288,
        timeout: 4000,
        input: query.join('\n') + '\n',
        encoding: 'utf8',
      },
    )
    ensure(!info.error && info.status === 0)
    const types = info.stdout.split('\n')
    return branches.map((b, i) => ({
      ...b,
      node: types[2 * i] === 'blob' || types[2 * i + 1] === 'blob',
    }))
  }
  inputs(repo: string, run: IntakeRun) {
    ensure(run.profile !== 'intake')
    const names = ['index.mjs', run.profile === 'test' ? 'index.test.mjs' : 'build.mjs']
    return names.map((name) => {
      const entry = git(repo, 'ls-tree', run.sha, '--', name).toString().trimEnd()
      const match = /^100(?:644|755) blob ([a-f0-9]{40})\t(.+)$/.exec(entry)
      const id = match?.[1]
      if (!id || match?.[2] !== name) throw new Error('Profile unavailable')
      const bytes = git(repo, 'cat-file', 'blob', id)
      ensure(
        createHash('sha1')
          .update('blob ' + bytes.length + '\0')
          .update(bytes)
          .digest('hex') === id,
      )
      return { name, bytes }
    })
  }
  async check(repo: string, run: IntakeRun, signal: AbortSignal): Promise<CheckResult> {
    const start = performance.now()
    const stage = mkdtempSync(join(tmpdir(), 'forgecrade-check-'))
    try {
      for (const { name, bytes } of this.inputs(repo, run))
        writeFileSync(join(stage, name), bytes, { flag: 'wx', mode: 0o400 })
      const build = run.profile === 'build'
      const remaining = Math.floor(run.seconds * 1000 - (performance.now() - start))
      ensure(remaining > 0)
      const result = await runNode(
        stage,
        build ? ['build.mjs'] : ['--test', 'index.test.mjs'],
        signal,
        remaining,
        build,
      )
      const durationMs = Math.ceil(performance.now() - start)
      const exit = durationMs > run.seconds * 1000 || signal.aborted ? -1 : result.status
      return {
        exit,
        durationMs,
        outcome: exit === 0 ? 'passed' : exit < 0 ? 'interrupted' : 'failed',
      }
    } finally {
      rmSync(stage, { recursive: true, force: true })
    }
  }
}
