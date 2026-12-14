import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdirSync, lstatSync, readFileSync, readdirSync, writeFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  LocalBranch,
  workFiles,
  workRef,
  workSeed,
  type IntakeRun,
  type WorkAttempt,
  type Workflow,
} from '@forgecrade/contracts'
import { directory, env, gitOptions, ensure, regular } from '@forgecrade/runtime'

const options = [
  ...gitOptions,
  '-c',
  'user.name=Forgecrade',
  '-c',
  'user.email=workflow@example.invalid',
]
const sha = LocalBranch.shape.sha
const publishScript = fileURLToPath(new URL('../../../scripts/publish-invoice.py', import.meta.url))
type Recorded = Workflow['attempts'][number]
export function outputFile(task: WorkAttempt['task']) {
  if (task === 'review' || task === 'qa') return
  return task === 'examples' ? workFiles[1] : workFiles[0]
}
function execute(repo: string, args: string[], input?: Buffer | string, script = false) {
  return new Promise<Buffer>((resolve, reject) => {
    const child = execFile(
      script ? '/usr/bin/python3' : '/usr/bin/git',
      script ? [publishScript] : [...options, ...args],
      {
        cwd: directory(repo),
        env: { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' },
        encoding: 'buffer',
        timeout: 5000,
        killSignal: 'SIGKILL',
        maxBuffer: 524288,
      },
      (error, stdout) => (error ? reject(new Error('Unconfirmed Git operation')) : resolve(stdout)),
    )
    child.stdin?.on('error', reject).end(input)
  })
}
async function git(repo: string, ...args: string[]) {
  return (await execute(repo, args)).toString().trimEnd()
}
async function object(repo: string, type: 'blob' | 'tree' | 'commit', id: string) {
  const bytes = await execute(repo, ['cat-file', type, sha.parse(id)])
  ensure(
    createHash('sha1')
      .update(type + ' ' + bytes.length + '\0')
      .update(bytes)
      .digest('hex') === id,
  )
  return bytes
}
async function files(repo: string, commit: string) {
  const header = (await object(repo, 'commit', commit)).toString().split('\n')
  const tree = sha.parse(header[0]?.slice(5))
  await object(repo, 'tree', tree)
  const entries = (await git(repo, 'ls-tree', tree)).split('\n')
  ensure(entries.length === workFiles.length)
  const content: string[] = []
  for (const [index, name] of workFiles.entries()) {
    const entry = /^100644 blob ([a-f0-9]{40})\t(.+)$/.exec(entries[index] ?? '')
    ensure(entry?.[2] === name)
    const data = await object(repo, 'blob', sha.parse(entry?.[1]))
    ensure(
      data.length > 0 &&
        data.length <= 8192 &&
        Buffer.from(data.toString()).equals(data) &&
        !data.includes(0),
    )
    content.push(data.toString())
  }
  return content
}
export async function checkSource(repo: string, run: IntakeRun) {
  ensure(
    (await git(repo, 'remote')) === '' &&
      (await git(repo, 'rev-parse', '--verify', 'refs/heads/' + run.branch)) === run.sha,
  )
  const input = await files(repo, run.sha)
  ensure(input.every((v, i) => v === workSeed[i]))
}
function stamp(paths: string[]) {
  return paths.map((path) => {
    const s = statSync(path, { bigint: true })
    return [path, [String(s.dev), String(s.ino), String(s.ctimeNs)]]
  })
}
export class WorkGit {
  readonly repo: string
  constructor(
    readonly root: string,
    readonly source: string,
    readonly run: IntakeRun,
  ) {
    this.repo = join(root, 'repo')
  }
  async init() {
    mkdirSync(this.root, { mode: 0o700 })
    mkdirSync(this.repo, { mode: 0o700 })
    await git(this.repo, 'init', '--template=', '-q', '-b', 'main', '--object-format=sha1')
    const base = this.run.sha
    // Only the pinned commit and its two known files enter the private object store.
    for (const [index, name] of workFiles.entries())
      writeFileSync(join(this.repo, name), workSeed[index] ?? '', { flag: 'wx' })
    await git(this.repo, 'add', '--', ...workFiles)
    const tree = await git(this.repo, 'write-tree')
    const commit = await object(this.source, 'commit', base)
    ensure(commit.toString().startsWith('tree ' + tree + '\n'))
    ensure(
      (await execute(this.repo, ['hash-object', '-t', 'commit', '-w', '--stdin'], commit))
        .toString()
        .trim() === base,
    )
    if (commit.toString().split('\n')[1]?.startsWith('parent '))
      writeFileSync(join(this.repo, '.git/shallow'), base + '\n', { flag: 'wx' })
    await git(this.repo, 'update-ref', 'refs/heads/main', base)
  }
  async combine(parents: string[]) {
    const [a, b] = parents
    if (!a) throw new Error('Empty input')
    if (!b) return a
    await Promise.all(parents.map((parent) => files(this.repo, parent)))
    const tree = sha.parse(await git(this.repo, 'merge-tree', '--write-tree', a, b))
    return sha.parse(
      await git(this.repo, 'commit-tree', tree, '-p', a, '-p', b, '-m', 'Join verified tasks'),
    )
  }
  async checkout(a: WorkAttempt) {
    const path = join(this.root, a.id)
    await git(this.repo, 'worktree', 'add', '--detach', '-q', path, a.input)
    return directory(path)
  }
  path(a: Recorded) {
    const turn = a.outcome?.turn
    return turn
      ? join(this.root, a.id, 't3-runtime/worktrees/repo', turn.worktree)
      : join(this.root, a.id)
  }
  async verifyBranch(path: string, a: WorkAttempt, branch: string) {
    ensure((await git(path, 'symbolic-ref', 'HEAD')) === 'refs/heads/' + branch)
    await this.inspect(path, a)
  }
  async inspect(path: string, a: WorkAttempt, commit?: string) {
    ensure(
      (await git(path, 'rev-parse', '--path-format=absolute', '--git-common-dir')) ===
        join(this.repo, '.git'),
    )
    ensure((await git(path, 'rev-parse', 'HEAD')) === a.input)
    ensure(readdirSync(path).sort().join(',') === '.git,' + workFiles.join(','))
    const content = await files(this.repo, commit ?? a.input)
    for (const [i, name] of workFiles.entries()) {
      const file = join(path, name)
      const s = lstatSync(file)
      ensure(s.isFile() && s.nlink === 1 && s.size > 0 && s.size <= 8192 && (s.mode & 0o111) === 0)
      if (commit || name !== outputFile(a.task)) regular(file, content[i] ?? '')
    }
    return content
  }
  async candidateDiff(candidate: string) {
    return git(
      this.repo,
      'diff',
      '--no-ext-diff',
      '--no-textconv',
      '--no-color',
      this.run.sha,
      candidate,
      '--',
      ...workFiles,
    )
  }
  async record(path: string, a: WorkAttempt) {
    await this.inspect(path, a)
    const name = outputFile(a.task)
    if (!name) throw new Error('Read-only task')
    const file = join(path, name)
    const bytes = readFileSync(file)
    ensure(!bytes.includes(0) && Buffer.from(bytes.toString()).equals(bytes))
    const blob = sha.parse(
      (await execute(this.repo, ['hash-object', '-w', '--stdin'], bytes)).toString().trim(),
    )
    const entries = (await git(this.repo, 'ls-tree', a.input)).split('\n')
    const tree = sha.parse(
      (
        await execute(
          this.repo,
          ['mktree'],
          entries
            .map((e) => (e.endsWith('\t' + name) ? '100644 blob ' + blob + '\t' + name : e))
            .join('\n') + '\n',
        )
      )
        .toString()
        .trim(),
    )
    const commit = sha.parse(
      await git(
        this.repo,
        'commit-tree',
        tree,
        '-p',
        a.input,
        '-m',
        a.task + ' ' + a.number + ' ' + a.id,
      ),
    )
    ensure((await git(this.repo, 'diff', '--name-only', a.input, commit)) === name)
    await this.inspect(path, a, commit)
    // Keep evidence reachable even when an interrupted run never creates a delivery ref.
    await git(this.repo, 'update-ref', 'refs/forgecrade/attempts/' + a.id, commit, '')
    return commit
  }
  async validate(flow: Workflow) {
    const paths: string[] = []
    for (const a of flow.attempts) {
      const path = this.path(a)
      const out = a.outcome
      if (!out) throw new Error('Missing evidence')
      paths.push(path, ...workFiles.map((n) => join(path, n)))
      await this.inspect(path, a, out.commit)
      if (a.parents.length === 2) {
        ensure((await git(this.repo, 'show', '-s', '--format=%P', a.input)) === a.parents.join(' '))
        ensure(
          (await git(this.repo, 'merge-tree', '--write-tree', ...a.parents)) ===
            (await git(this.repo, 'show', '-s', '--format=%T', a.input)),
        )
      }
      if (out.verdict === 'written') {
        ensure(
          (await git(this.repo, 'rev-parse', '--verify', 'refs/forgecrade/attempts/' + a.id)) ===
            out.commit,
        )
        ensure((await git(this.repo, 'show', '-s', '--format=%P', out.commit)) === a.input)
        ensure(
          (await git(this.repo, 'diff', '--name-only', a.input, out.commit)) === outputFile(a.task),
        )
      }
    }
    return paths
  }
  async publish(flow: Workflow, confirmIdentity: () => void) {
    const gate = flow.gate
    if (!gate || flow.status !== 'approved') throw new Error('Missing approval')
    const ref = workRef(this.run.id)
    const candidate = gate.candidate
    const paths = flow.attempts.flatMap((a) => [
      this.path(a),
      ...workFiles.map((n) => join(this.path(a), n)),
    ])
    const snapshot = stamp(paths)
    await this.validate(flow)
    await checkSource(this.source, this.run)
    ensure(Date.now() < gate.expiresAt && (await git(this.source, 'for-each-ref', ref)) === '')
    const pack = await execute(
      this.repo,
      ['pack-objects', '--stdout', '--revs'],
      candidate + '\n^' + this.run.sha + '\n',
    )
    confirmIdentity()
    await execute(this.source, ['unpack-objects', '-q'], pack)
    await files(this.source, candidate)
    confirmIdentity()
    await execute(
      this.source,
      [],
      JSON.stringify({
        gate: gate.id,
        options,
        snapshot,
        expiresAt: gate.expiresAt,
        updates:
          'verify refs/heads/' +
          this.run.branch +
          ' ' +
          this.run.sha +
          '\ncreate ' +
          ref +
          ' ' +
          candidate,
      }),
      true,
    )
    await this.confirm(candidate, gate.id)
  }
  async confirm(candidate: string, gate: string) {
    const ref = workRef(this.run.id)
    const stable = async () => {
      ensure(
        (await git(
          this.source,
          'for-each-ref',
          '--format=%(refname) %(objectname) %(symref)',
          ref,
        )) ===
          ref + ' ' + candidate,
      )
      ensure(
        (await git(this.source, 'reflog', 'show', '--format=%H %gs', ref)) ===
          candidate + ' forgecrade-' + gate,
      )
    }
    await stable()
    await files(this.source, candidate)
    await stable()
  }
}
