import { privateBranch } from './pilot-base.js'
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
  type TextSelection,
  type WorkAttempt,
  type Workflow,
} from '@forgecrade/contracts'
import { correctedSuite } from './test-finding.js'
import { selectedFiles } from '@forgecrade/domain'
import { catalogBase, directory, env, gitOptions, ensure, regular } from '@forgecrade/runtime'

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
type Inspection = { input: string; task: WorkAttempt['task'] | 'suggest' }
export function outputFile(task: Inspection['task'], names: Names) {
  if (task === 'review' || task === 'qa' || task === 'suggest') return
  return task === 'examples' ? names[1] : names[0]
}
export class WorkGitError extends Error {
  constructor(readonly exit: number | string | null) {
    super('Unconfirmed Git operation')
  }
}
function execute(
  repo: string,
  args: string[],
  input?: Buffer | string,
  script = false,
  signal?: AbortSignal,
) {
  return new Promise<Buffer>((resolve, reject) => {
    const child = execFile(
      script ? '/usr/bin/python3' : '/usr/bin/git',
      script ? [publishScript] : [...options, ...args],
      {
        cwd: directory(repo),
        env: {
          ...env,
          GIT_NO_REPLACE_OBJECTS: '1',
          GIT_NO_LAZY_FETCH: '1',
          ...(signal
            ? {
                GIT_AUTHOR_DATE: '2001-01-01T00:00:00Z',
                GIT_COMMITTER_DATE: '2001-01-01T00:00:00Z',
              }
            : {}),
        },
        signal,
        encoding: 'buffer',
        timeout: 5000,
        killSignal: 'SIGKILL',
        maxBuffer: args[0] === 'cat-file' && args[1] === '--batch' ? 2097152 : 524288,
      },
      (error, stdout) => {
        if (!error) {
          resolve(stdout)
          return
        }
        const failed = () => reject(new WorkGitError(error.code ?? null))
        // execFile can report an abort before the killed process has exited.
        // The DAG keeps its owner until the Git effect has actually stopped.
        if (
          signal &&
          child.pid !== undefined &&
          child.exitCode === null &&
          child.signalCode === null
        )
          child.once('close', failed)
        else failed()
      },
    )
    child.stdin
      ?.on('error', (error) => {
        if (!signal) reject(error)
      })
      .end(input)
  })
}
export function dagGitCommand(repo: string, args: string[], signal: AbortSignal) {
  return execute(repo, args, undefined, false, signal)
}
async function git(repo: string, ...args: string[]) {
  return (await execute(repo, args)).toString().trimEnd()
}
async function object(repo: string, type: 'blob' | 'tree' | 'commit', id: string) {
  const bytes = await execute(repo, ['cat-file', type, sha.parse(id)])
  verifyObject(type, id, bytes)
  return bytes
}
function verifyObject(type: string, id: string, bytes: Buffer) {
  ensure(
    createHash('sha1')
      .update(type + ' ' + bytes.length + '\0')
      .update(bytes)
      .digest('hex') === id,
  )
}
// Only the isolated scale harness supplies this capability. No API field,
// repository metadata or environment variable enables it in the local service.
export { catalogBase }
export const catalogTree = '7b4181775e58ef4120d5d5c559b0839ec68ccc5d'
export type CatalogBench = { source: string; generate: (repo: string) => void }

// Walk one catalog tip only. The fixed baseline has 1,032 objects. Allow
// the three writers, join and two corrections, never unrelated refs or reflogs.
// A listing or a size check alone cannot prove every blob is readable.
export async function verifyCatalogGraph(repo: string, tip: string) {
  const listing = await git(
    repo,
    'rev-list',
    '--objects',
    '--no-object-names',
    '--missing=error',
    '--max-count=8',
    sha.parse(tip),
  )
  const ids = listing.split('\n')
  ensure(ids.length >= 1032 && ids.length <= 1056 && ids.every((id) => sha.safeParse(id).success))
  const expected = new Set(ids)
  ensure(expected.has(tip) && expected.has(catalogBase) && expected.has(catalogTree))
  const batch = await execute(repo, ['cat-file', '--batch'], listing + '\n')
  let offset = 0
  let commits = 0
  for (const id of ids) {
    const end = batch.indexOf(10, offset)
    ensure(end >= offset && end - offset < 80)
    const [oid, type = '', length] = batch.toString('ascii', offset, end).split(' ')
    ensure(oid === id && (type === 'commit' || type === 'tree' || type === 'blob'))
    const size = Number(length)
    offset = end + 1
    ensure(Number.isSafeInteger(size) && size > 0 && batch[offset + size] === 10)
    const bytes = batch.subarray(offset, offset + size)
    verifyObject(type, id, bytes)
    offset += size + 1
    if (type === 'commit') {
      commits++
      ensure(commits <= 7)
      const headers = bytes.toString().split('\n\n', 1)[0]?.split('\n') ?? []
      const parents = headers.filter((line) => line.startsWith('parent '))
      ensure(id === catalogBase ? parents.length === 0 : parents.length >= 1 && parents.length <= 2)
      ensure(parents.every((line) => expected.has(line.slice(7))))
    }
  }
  ensure(offset === batch.length)
}

async function files(repo: string, commit: string, names: Names, catalog?: CatalogBench) {
  const header = (await object(repo, 'commit', commit)).toString().split('\n')
  const tree = sha.parse(header[0]?.slice(5))
  await object(repo, 'tree', tree)
  const entries = (await git(repo, 'ls-tree', tree)).split('\n')
  if (catalog)
    ensure(names === workFiles && entries.pop() === '040000 tree ' + catalogTree + '\tlibrary')
  ensure(entries.length === names.length)
  const content: string[] = []
  for (const [index, name] of names.entries()) {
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
type Names = NonNullable<ReturnType<typeof selectedFiles>>
export function namesFor(run: IntakeRun) {
  const selection = run.proposal?.binding?.selection
  if (!selection) return workFiles
  const names = selectedFiles(selection.files)
  if (!names) throw new Error('Unsupported file pair')
  return names
}
export async function inspectSource(
  repo: string,
  run: IntakeRun,
  requested: TextSelection['files'],
  catalog?: CatalogBench,
) {
  const names = selectedFiles(requested)
  if (!names) throw new Error('Unsupported file pair')
  ensure(
    (await git(repo, 'remote')) === '' &&
      (await git(repo, 'rev-parse', '--verify', 'refs/heads/' + run.branch)) === run.sha,
  )
  if (catalog) ensure(catalog.source === repo && run.sha === catalogBase)
  const input = await files(repo, run.sha, names, catalog)
  if (catalog) await verifyCatalogGraph(repo, run.sha)
  const [module, suite] = input
  if (!module || !suite) throw new Error('Missing input')
  // Only a named identity function and an inert test placeholder are admitted.
  // Local variants never enter the Codex bridge.
  const identity = /^export function format\(([a-zA-Z]{1,16})\)\s*\{\s*return \1;?\s*\};?$/
  const arrow = /^export const format\s*=\s*([a-zA-Z]{1,16})\s*=>\s*\1;?$/
  ensure(identity.test(module.trim()) || arrow.test(module.trim()))
  ensure(/^\/\/[ A-Za-z0-9._-]{1,160}$/.test(suite.trim()))
  const standard = names === workFiles && input.every((v, i) => v === workSeed[i])
  return { input, kind: standard ? ('standard' as const) : ('local' as const) }
}
export async function checkSource(repo: string, run: IntakeRun, catalog?: CatalogBench) {
  const source = await inspectSource(repo, run, [...namesFor(run)], catalog)
  ensure(source.kind === (run.proposal?.binding?.source ?? 'standard'))
  return source.input
}
function stamp(paths: string[]) {
  return paths.map((path) => {
    const s = statSync(path, { bigint: true })
    return [path, [String(s.dev), String(s.ino), String(s.ctimeNs)]]
  })
}
export class WorkGit {
  readonly repo: string
  readonly names: Names
  constructor(
    readonly root: string,
    readonly source: string,
    readonly run: IntakeRun,
    readonly catalog?: CatalogBench,
  ) {
    this.repo = join(root, 'repo')
    this.names = namesFor(run)
  }
  async init() {
    mkdirSync(this.root, { mode: 0o700 })
    mkdirSync(this.repo, { mode: 0o700 })
    await git(
      this.repo,
      'init',
      '--template=',
      '-q',
      '-b',
      privateBranch(this.run.sha),
      '--object-format=sha1',
    )
    const base = this.run.sha
    // Rebuild only the authorized inputs. The scale fixture regenerates its frozen library.
    const input = await checkSource(this.source, this.run, this.catalog)
    for (const [index, name] of this.names.entries())
      writeFileSync(join(this.repo, name), input[index] ?? '', { flag: 'wx' })
    await git(this.repo, 'add', '--', ...this.names)
    if (this.catalog) {
      this.catalog.generate(this.repo)
      await git(this.repo, 'add', '--', 'library')
    }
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
    await git(this.repo, 'update-ref', 'refs/heads/' + privateBranch(base), base)
  }
  async combine(parents: string[]) {
    const [a, b] = parents
    if (!a) throw new Error('Empty input')
    if (!b) return a
    await Promise.all(parents.map((parent) => files(this.repo, parent, this.names, this.catalog)))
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
  async verifyBranch(path: string, a: Inspection, branch: string) {
    ensure((await git(path, 'symbolic-ref', 'HEAD')) === 'refs/heads/' + branch)
    await this.inspect(path, a)
  }
  async inspect(path: string, a: Inspection, commit?: string) {
    ensure(
      (await git(path, 'rev-parse', '--path-format=absolute', '--git-common-dir')) ===
        join(this.repo, '.git'),
    )
    ensure((await git(path, 'rev-parse', 'HEAD')) === a.input)
    ensure(
      readdirSync(path).sort().join(',') ===
        '.git,' + this.names.join(',') + (this.catalog ? ',library' : ''),
    )
    if (this.catalog) {
      directory(join(path, 'library'))
      ensure(
        (await git(
          path,
          'status',
          '--porcelain',
          '--ignored',
          '--untracked-files=all',
          '--',
          'library',
        )) === '',
      )
    }
    const content = await files(this.repo, commit ?? a.input, this.names, this.catalog)
    for (const [i, name] of this.names.entries()) {
      const file = join(path, name)
      const s = lstatSync(file)
      ensure(s.isFile() && s.nlink === 1 && s.size > 0 && s.size <= 8192 && (s.mode & 0o111) === 0)
      if (commit || name !== outputFile(a.task, this.names)) regular(file, content[i] ?? '')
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
      ...this.names,
    )
  }
  async record(path: string, a: WorkAttempt) {
    const [, previous] = await this.inspect(path, a)
    const name = outputFile(a.task, this.names)
    if (!name) throw new Error('Read-only task')
    const file = join(path, name)
    const bytes = readFileSync(file)
    ensure(!bytes.includes(0) && Buffer.from(bytes.toString()).equals(bytes))
    if (a.task === 'examples' && a.number > 1) {
      const selection = this.run.proposal?.binding?.selection
      ensure(!!selection && !!previous && correctedSuite(selection, previous, bytes.toString()))
    }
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
  // Observation never hashes with -w, merges, checks out or creates refs.
  async observedCommit(path: string, a: WorkAttempt) {
    const role = a.task === 'examples' ? 'examples' : 'module'
    await this.verifyBranch(path, a, 'factory/' + a.id + '/' + role)
    ensure(
      (await git(this.repo, 'rev-parse', 'refs/heads/' + privateBranch(this.run.sha))) ===
        this.run.sha,
    )
    ensure((await git(this.source, 'for-each-ref', workRef(this.run.id))) === '')
    const ref = 'refs/forgecrade/attempts/' + a.id
    const row = await git(this.repo, 'for-each-ref', '--format=%(refname) %(objectname)', ref)
    if (!row) return undefined
    const commit = sha.parse(row.split(' ')[1])
    ensure(row === ref + ' ' + commit)
    await this.inspect(path, a, commit)
    ensure(
      (await git(this.repo, 'show', '-s', '--format=%P%n%s', commit)) ===
        a.input + '\n' + a.task + ' ' + a.number + ' ' + a.id,
    )
    ensure(
      (await git(this.repo, 'diff', '--name-only', a.input, commit)) ===
        outputFile(a.task, this.names),
    )
    return commit
  }
  async validate(flow: Workflow) {
    const paths: string[] = []
    for (const a of flow.attempts) {
      const path = this.path(a)
      const out = a.outcome
      if (!out) throw new Error('Missing evidence')
      paths.push(path, ...this.names.map((n) => join(path, n)))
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
          (await git(this.repo, 'diff', '--name-only', a.input, out.commit)) ===
            outputFile(a.task, this.names),
        )
      }
    }
    return paths
  }
  async publish(flow: Workflow, confirmIdentity: () => void) {
    const gate = flow.gate
    if (!gate || flow !== this.run.workflow || flow.status !== 'approved')
      throw new Error('Missing approval')
    const qa = flow.attempts.at(-2),
      review = flow.attempts.at(-1)
    ensure(
      qa?.task === 'qa' &&
        qa.input === gate.candidate &&
        qa.outcome?.commit === gate.candidate &&
        qa.outcome.verdict === 'passed' &&
        qa.outcome.exit === 0 &&
        review?.task === 'review' &&
        review.id !== qa.id &&
        review.input === gate.candidate &&
        review.outcome?.commit === gate.candidate &&
        review.outcome.verdict === 'approved',
    )
    const ref = workRef(this.run.id)
    const candidate = gate.candidate
    const paths = flow.attempts.flatMap((a) => [
      this.path(a),
      ...this.names.map((n) => join(this.path(a), n)),
    ])
    const snapshot = stamp(paths)
    await this.validate(flow)
    await checkSource(this.source, this.run, this.catalog)
    ensure(Date.now() < gate.expiresAt && (await git(this.source, 'for-each-ref', ref)) === '')
    const pack = await execute(
      this.repo,
      ['pack-objects', '--stdout', '--revs'],
      candidate + '\n^' + this.run.sha + '\n',
    )
    confirmIdentity()
    await execute(this.source, ['unpack-objects', '-q'], pack)
    await this.verifyDestination(candidate)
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
  private async verifyDestination(candidate: string) {
    await files(this.source, candidate, this.names, this.catalog)
    if (this.catalog) await verifyCatalogGraph(this.source, candidate)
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
    await this.verifyDestination(candidate)
    await stable()
  }
}
