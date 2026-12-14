import { createHash } from 'node:crypto'
import { execFile } from 'node:child_process'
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
const scripts = { build: 'build.mjs', test: 'index.test.mjs' } as const
export type CheckInputs = { name: string; bytes: Buffer }[]
export class LocalProjects {
  readonly scope: string
  constructor(
    readonly root: string,
    private readonly application: string,
  ) {
    ensure(isAbsolute(root) && resolve(root) === root && root !== sep)
    this.scope = fingerprint(root)
  }
  protected git(repo: string, signal: AbortSignal, args: string[], input?: string) {
    signal.throwIfAborted()
    return new Promise<Buffer>((resolve, reject) => {
      const child = execFile(
        '/usr/bin/git',
        [...gitOptions, ...args],
        {
          cwd: directory(repo),
          env: { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' },
          signal,
          killSignal: 'SIGKILL',
          maxBuffer: input ? 524288 : 262144,
          encoding: 'buffer',
        },
        (error, stdout) => (error ? reject(new Error('Git unavailable')) : resolve(stdout)),
      )
      child.stdin?.on('error', reject).end(input)
    })
  }
  identify(name: string, expected?: string) {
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
    return { repo, identity }
  }
  async inspect(name: string, signal: AbortSignal, expected?: string) {
    const { repo, identity } = this.identify(name, expected)
    const paths = await this.git(repo, signal, [
      'rev-parse',
      '--show-toplevel',
      '--absolute-git-dir',
    ])
    ensure(paths.toString() === repo + '\n' + join(repo, '.git') + '\n')
    return this.identify(name, identity)
  }
  async branches(repo: string, signal: AbortSignal) {
    const rows = (
      await this.git(repo, signal, [
        'for-each-ref',
        '--format=%(refname:strip=2)%00%(objectname)%00%(objecttype)%00%(symref)',
        'refs/heads/',
      ])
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
    const info = await this.git(
      repo,
      signal,
      ['cat-file', '--batch-check=%(objecttype)'],
      query.join('\n') + '\n',
    )
    const types = info.toString().split('\n')
    return branches.map((b, i) => ({
      ...b,
      node: types[2 * i] === 'blob' || types[2 * i + 1] === 'blob',
    }))
  }
  async head(repo: string, branch: string, signal: AbortSignal) {
    return (await this.git(repo, signal, ['rev-parse', '--verify', 'refs/heads/' + branch]))
      .toString()
      .trimEnd()
  }
  async inputs(repo: string, run: IntakeRun, signal: AbortSignal): Promise<CheckInputs> {
    if (run.profile === 'intake') throw new Error('No check configured')
    const names = ['index.mjs', scripts[run.profile]]
    const inputs: CheckInputs = []
    for (const name of names) {
      const entry = (await this.git(repo, signal, ['ls-tree', run.sha, '--', name]))
        .toString()
        .trimEnd()
      const match = /^100(?:644|755) blob ([a-f0-9]{40})\t(.+)$/.exec(entry)
      const id = match?.[1]
      if (!id || match?.[2] !== name) throw new Error('Profile unavailable')
      const bytes = await this.git(repo, signal, ['cat-file', 'blob', id])
      ensure(
        createHash('sha1')
          .update('blob ' + bytes.length + '\0')
          .update(bytes)
          .digest('hex') === id,
      )
      inputs.push({ name, bytes })
    }
    return inputs
  }
  protected readonly run = runNode
  async check(inputs: CheckInputs, run: IntakeRun, signal: AbortSignal): Promise<CheckResult> {
    const start = performance.now()
    const stage = mkdtempSync(join(tmpdir(), 'forgecrade-check-'))
    try {
      ensure(
        run.profile !== 'intake' &&
          inputs.length === 2 &&
          inputs[0]?.name === 'index.mjs' &&
          inputs[1]?.name === scripts[run.profile],
      )
      for (const { name, bytes } of inputs)
        writeFileSync(join(stage, name), bytes, { flag: 'wx', mode: 0o400 })
      const build = run.profile === 'build'
      const remaining = Math.floor(run.seconds * 1000 - (performance.now() - start))
      ensure(remaining > 0)
      const result = await this.run(
        stage,
        build ? [scripts.build] : ['--test', scripts.test],
        signal,
        remaining,
        build,
        true,
      )
      const durationMs = Math.ceil(performance.now() - start)
      if (!result.started && !signal.aborted && durationMs < run.seconds * 1000)
        return { exit: -1, durationMs, outcome: 'unavailable' }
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
