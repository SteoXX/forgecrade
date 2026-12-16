import { createHash } from 'node:crypto'
import { promisify } from 'node:util'
import { execFile, spawnSync } from 'node:child_process'
import {
  mkdtempSync,
  renameSync,
  rmdirSync,
  rmSync,
  existsSync,
  lstatSync,
  readFileSync,
  readdirSync,
  writeFileSync,
} from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'
import { Worker } from 'node:worker_threads'
import { once } from 'node:events'
import {
  approvalLifetimeMs,
  destination,
  type Job,
  type ModuleId,
  type Review,
} from '@forgecrade/contracts'
import { requestIntegration, same, type Plan } from '@forgecrade/domain'
import { withFixtureLock } from './fixture-lock.js'
import { directory, ensure, env, gitOptions, regular, ToyRepository } from './toy.js'

const publishScript = fileURLToPath(new URL('../../../scripts/publish-invoice.py', import.meta.url))
const fixtureEnv = {
  ...env,
  GIT_NO_REPLACE_OBJECTS: '1',
  GIT_NO_LAZY_FETCH: '1',
  GIT_AUTHOR_NAME: 'Fixture',
  GIT_AUTHOR_EMAIL: 'fixture@example.invalid',
  GIT_COMMITTER_NAME: 'Fixture',
  GIT_COMMITTER_EMAIL: 'fixture@example.invalid',
  GIT_AUTHOR_DATE: '2000-01-01T00:00:00Z',
  GIT_COMMITTER_DATE: '2000-01-01T00:00:00Z',
}
const gitBufferBytes = 65536
const maxObjectBytes = 4096
const snapshotFiles = ['README.md', 'net.txt', 'summary.txt', 'tax.txt', 'total.txt']
function gitBytes(
  cwd: string,
  args: string[],
  input?: string | Buffer,
  allowed = [0],
  lock?: number,
) {
  const result = spawnSync('git', [...gitOptions, ...args], {
    cwd: directory(cwd),
    env: fixtureEnv,
    input,
    stdio: [input ? 'pipe' : 'ignore', 'pipe', 'pipe', lock ?? 'ignore'],
    timeout: 5000,
    maxBuffer: gitBufferBytes,
  })
  ensure(!result.error && result.status !== null && allowed.includes(result.status))
  return { code: result.status, out: result.stdout }
}
function git(cwd: string, args: string[], input?: string, allowed = [0], lock?: number) {
  const { code, out } = gitBytes(cwd, args, input, allowed, lock)
  return { code, out: out.toString('utf8').trimEnd() }
}
function oid(value: string) {
  ensure(/^[0-9a-f]{40}$/.test(value))
  return value
}
function objectId(type: string, body: Buffer | string) {
  return createHash('sha1')
    .update(type + ' ' + Buffer.byteLength(body) + '\0')
    .update(body)
    .digest('hex')
}
function objectHeader(row: string) {
  const match = /^([0-9a-f]{40}) (commit|tree|blob) ([0-9]+)$/.exec(row)
  if (!match) throw new Error('Invalid fixture object')
  const size = Number(match[3])
  ensure(size <= maxObjectBytes)
  return { id: match[1], type: match[2], size }
}
function moduleFile(plan: Plan, task: ModuleId) {
  return (plan.seed.scenario === 'conflict' && task === 'summary' ? 'total' : task) + '.txt'
}
export function agentBranch(key: string, version?: 2) {
  return 'factory/' + (version === 2 ? key.slice(0, 36) + '/' + key.slice(37) : key)
}
function name(job: Job) {
  return job.task + '-' + job.attempt
}

// Independent acceptance values for the synthetic invoice.
const expected = { net: 100, tax: 22, total: 122, summary: 200 }

class SymbolicDestination extends Error {}
class ExpiredGate extends Error {}
class ReplacedCheckout extends Error {}
type RunGit = (args: string[], allowed?: number[]) => ReturnType<typeof git>

export class InvoiceRepository {
  readonly toy: ToyRepository
  constructor(
    readonly root: string,
    private readonly signal?: AbortSignal,
  ) {
    this.toy = new ToyRepository(root)
  }
  provision() {
    // Publish only a complete seed. A crash can strand a private staging
    // directory, never a partial repo at the canonical fixture location.
    if (!existsSync(this.toy.repo)) {
      const stage = mkdtempSync(join(this.root, '.seed-'))
      const seed = new ToyRepository(stage, this.signal)
      seed.assertReady(seed.provision())
      ensure(!existsSync(this.toy.repo))
      renameSync(seed.repo, this.toy.repo)
      rmdirSync(stage)
    }
    const base = this.toy.original()
    this.toy.assertReady(base)
    ensure(!this.target())
    return base
  }
  #git(...args: string[]) {
    return git(this.toy.repo, args).out
  }
  target() {
    const symbolic = git(
      this.toy.repo,
      ['symbolic-ref', '--no-recurse', '-q', destination],
      undefined,
      [0, 1],
    )
    if (symbolic.code === 0) throw new SymbolicDestination()
    const result = git(
      this.toy.repo,
      ['rev-parse', '--quiet', '--verify', destination],
      undefined,
      [0, 1],
    )
    return result.code === 1 ? undefined : oid(result.out)
  }
  assertIdle() {
    withFixtureLock(this.root, () => true, this.signal)
  }
  #write(cwd: string, args: string[], check?: () => void, input?: string, allowed = [0]) {
    return withFixtureLock(
      this.root,
      (fd) => {
        check?.()
        return git(cwd, args, input, allowed, fd)
      },
      this.signal,
    )
  }
  #merge(parents: string[], message: string, run: RunGit) {
    const [left, right] = parents
    if (!left || !right || parents.length !== 2) throw new Error('Invalid inputs')
    const result = run(['merge-tree', '--write-tree', oid(left), oid(right)], [0, 1])
    if (result.code === 1) return null
    return oid(run(['commit-tree', oid(result.out), '-p', left, '-p', right, '-m', message]).out)
  }
  #input(job: Job, check?: () => void) {
    if (job.parents.length === 1 && job.parents[0]) return oid(job.parents[0])
    const sha = this.#merge(job.parents, 'Pinned dependencies', (args, allowed) =>
      this.#write(this.toy.repo, args, check, undefined, allowed),
    )
    if (!sha) throw new Error('Incompatible dependencies')
    return sha
  }
  // Only total has two inputs. Their flat trees differ solely by adding
  // net.txt and tax.txt. Verify their exact union without recreating Git objects.
  #verifyInput(job: Job, input: string) {
    const [left, right] = job.parents
    if (!right) return ensure(left === input)
    ensure(job.task === 'total' && job.attempt === 1 && !!left)
    const entries = (sha: string) => this.#git('ls-tree', oid(sha)).split('\n')
    const union = [...new Set(job.parents.flatMap(entries))].sort()
    ensure(union.length === 3 && same(entries(input).sort(), union))
    const tree = oid(this.#git('rev-parse', input + '^{tree}'))
    const stamp = 'Fixture <fixture@example.invalid> 946684800 +0000'
    const body = [
      'tree ' + tree,
      ...job.parents.map((sha) => 'parent ' + sha),
      'author ' + stamp,
      'committer ' + stamp,
      '',
      'Pinned dependencies',
      '',
    ].join('\n')
    ensure(objectId('commit', body) === input)
  }
  #path(job: Job) {
    return join(this.root, name(job))
  }
  #clean(job: Job) {
    return (
      git(this.#path(job), ['status', '--porcelain', '--untracked-files=all', '--ignored']).out ===
      ''
    )
  }
  #head(job: Job) {
    const path = directory(this.#path(job))
    const local = (...args: string[]) => git(path, args).out
    ensure(
      local('rev-parse', '--show-toplevel') === path &&
        local('rev-parse', '--path-format=absolute', '--git-common-dir') ===
          join(this.toy.repo, '.git') &&
        local('rev-parse', '--abbrev-ref', 'HEAD') === 'HEAD' &&
        this.#git('worktree', 'list', '--porcelain')
          .split('\n')
          .includes('worktree ' + path),
    )
    return oid(local('rev-parse', 'HEAD'))
  }
  prepare(job: Job, check?: () => void) {
    this.signal?.throwIfAborted()
    const path = this.#path(job)
    const input = this.#input(job, check)
    ensure(!existsSync(path))
    this.#write(this.toy.repo, ['worktree', 'add', '-q', '--detach', path, input], check)
    ensure(this.#head(job) === input && this.#clean(job))
  }
  protected hasCheckout(job: Job) {
    return existsSync(this.#path(job))
  }
  prepared(job: Job) {
    const head = this.#head(job)
    this.#verifyInput(job, head)
    ensure(this.#clean(job))
    return { path: this.#path(job), sha: head }
  }
  reviewedInput(sha: string) {
    return oid(this.#git('show', '-s', '--format=%P', oid(sha)))
  }
  async compute(
    plan: Plan,
    job: Job,
    interrupt?: AbortSignal,
    check?: () => void,
    _recovering?: boolean,
  ) {
    const path = directory(this.#path(job))
    const read = (id: 'net' | 'tax') => {
      const file = join(path, id + '.txt')
      const info = lstatSync(file)
      ensure(info.isFile() && info.nlink === 1 && info.size <= 4)
      const content = readFileSync(file, 'utf8')
      ensure(/^\d{1,3}\n$/.test(content))
      return Number(content)
    }
    const net = job.task === 'total' || job.task === 'summary' ? read('net') : 0
    const tax = job.task === 'total' ? read('tax') : 0
    const defect =
      job.attempt === 1 ? 'initial' : plan.seed.scenario === 'exhausted' ? 'persistent' : 'none'
    this.signal?.throwIfAborted()
    interrupt?.throwIfAborted()
    check?.()
    const worker = new Worker(new URL('./invoice-worker.js', import.meta.url), {
      env: {},
      resourceLimits: { maxOldGenerationSizeMb: 32, stackSizeMb: 2 },
      execArgv: [],
      workerData: { net, tax, task: job.task, defect },
    })
    try {
      const timeout = AbortSignal.timeout(5000)
      const signals = [timeout]
      if (this.signal) signals.push(this.signal)
      if (interrupt) signals.push(interrupt)
      const signal = AbortSignal.any(signals)
      const [value] = await once(worker, 'message', { signal })
      if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value > 999)
        throw new Error('Invalid result')
      return value + '\n'
    } finally {
      await worker.terminate()
    }
  }
  commit(plan: Plan, job: Job, value: string, check?: () => void) {
    this.signal?.throwIfAborted()
    const input = this.#head(job)
    this.#verifyInput(job, input)
    ensure(this.#clean(job) && /^\d{1,3}\n$/.test(value))
    const path = this.#path(job)
    const file = moduleFile(plan, job.task)
    const output = join(path, file)
    const previous = job.attempt === 2 ? this.#git('show', input + ':' + file) + '\n' : undefined
    if (previous !== undefined) regular(output, previous)
    const message = plan.seed.run + ' ' + name(job)
    check?.()
    if (previous === value) {
      // A receipt distinguishes a completed no-op from a checkout awaiting its worker.
      this.#write(path, ['commit', '--allow-empty', '-qm', message], check)
      return
    }
    writeFileSync(output, value, { flag: job.attempt === 1 ? 'wx' : 'w', mode: 0o644 })
    this.#write(path, ['add', '--', file], check)
    this.#write(path, ['commit', '-qm', message], check)
  }
  #scopeVote(job: Job, sha: string, file: string, changed: string, mode: string) {
    const allowed = changed === file + '\0' || (job.attempt === 2 && changed === '')
    if (!allowed || mode !== '100644' || !this.#clean(job)) return { sha, pass: false }
    const content = this.#git('show', sha + ':' + file)
    if (!/^\d{1,3}$/.test(content)) return { sha, pass: false }
    const output = join(this.#path(job), file)
    try {
      regular(output, content + '\n')
      return { sha, pass: (lstatSync(output).mode & 0o111) === 0 }
    } catch {
      return { sha, pass: false }
    }
  }
  #arithmeticVote(sha: string, file: string, task: ModuleId, mode: string) {
    const numericFile = mode === '100644' || mode === '100755'
    return {
      sha,
      pass: numericFile && this.#git('show', sha + ':' + file) === String(expected[task]),
    }
  }
  // Authenticate the attempt before classifying a missing or misnamed output as a veto.
  review(plan: Plan, job: Job): Review {
    const sha = this.#head(job)
    const input = this.reviewedInput(sha)
    this.#verifyInput(job, input)
    ensure(this.#git('show', '-s', '--format=%s', sha) === plan.seed.run + ' ' + name(job))
    const file = moduleFile(plan, job.task)
    const mode = this.#git('ls-tree', sha, '--', file).slice(0, 6)
    // A rename must expose both the deleted input and the new path. Keep names NUL-delimited.
    const changed = this.#git(
      'diff',
      '--no-ext-diff',
      '--no-renames',
      '--name-only',
      '-z',
      input,
      sha,
      '--',
    )
    const scope = this.#scopeVote(job, sha, file, changed, mode)
    const arithmetic = this.#arithmeticVote(sha, file, job.task, mode)
    const review = { ...job, sha, scope, arithmetic }
    return job.attempt === 2 && changed === '' ? { ...review, unchanged: true } : review
  }
  // Only the reviewed, numeric fixture output may cross the browser boundary.
  async change(plan: Plan, review: Review, signal: AbortSignal) {
    ensure(review.scope.pass)
    const file = moduleFile(plan, review.task)
    const value = async (sha: string) => {
      signal.throwIfAborted()
      const { stdout } = await promisify(execFile)(
        'git',
        [...gitOptions, 'show', oid(sha) + ':' + file],
        {
          cwd: directory(this.toy.repo),
          env: fixtureEnv,
          timeout: 5000,
          signal,
          maxBuffer: gitBufferBytes,
        },
      )
      ensure(/^\d{1,3}\n$/.test(stdout))
      return stdout.trimEnd()
    }
    const before = review.attempt === 2 ? await value(review.parents[0] ?? '') : null
    return { file: file.slice(0, -4), before, after: await value(review.sha) }
  }
  verify(plan: Plan) {
    ensure(this.toy.original() === plan.seed.baseSha)
    for (const review of plan.reviews) {
      const { task, attempt, parents } = review
      ensure(same(this.review(plan, { task, attempt, parents }), review))
    }
  }
  testedCandidate(plan: Plan) {
    this.verify(plan)
    const review = plan.reviews
      .slice()
      .reverse()
      .find(({ task, arithmetic }) => task === 'total' && arithmetic.pass)
    if (!review) throw new Error('Missing candidate')
    const { task, attempt, sha } = review
    const files = snapshotFiles.filter((file) => file !== 'summary.txt')
    ensure(this.#readableSnapshot(sha, files))
    ensure(this.#git('ls-tree', '-r', '--name-only', sha) === files.join('\n'))
    const values = ['net', 'tax', 'total'].map((id) => {
      const value = this.#git('show', sha + ':' + id + '.txt')
      ensure(/^\d{1,3}$/.test(value))
      return Number(value)
    })
    const [net, tax, total] = values
    ensure(net === expected.net && tax === expected.tax && total === net + tax)
    for (const source of plan.reviews.filter((item) => item.arithmetic.pass))
      this.#git('merge-base', '--is-ancestor', source.sha, sha)
    return { path: this.#path({ task, attempt, parents: review.parents }), sha }
  }
  verifyAgentWorktree(path: string, branch: string, sha: string) {
    const local = (...args: string[]) => git(path, args).out
    ensure(
      local('rev-parse', '--show-toplevel') === path &&
        local('rev-parse', '--path-format=absolute', '--git-common-dir') ===
          join(this.toy.repo, '.git') &&
        local('symbolic-ref', 'HEAD') === 'refs/heads/' + branch &&
        local('rev-parse', 'HEAD') === sha &&
        local('status', '--porcelain', '--untracked-files=all', '--ignored') === '',
    )
  }
  #candidate(plan: Plan, run: RunGit) {
    const decision = plan.decision
    if (plan.status !== 'approved' || decision?.choice !== 'approve')
      throw new Error('Approval required')
    const sources = decision.gate.sources
    // A fix points to the failed attempt. Its logical dependencies still come from the DAG.
    const inputs = new Set(plan.seed.graph.nodes.flatMap((node) => node.needs))
    const tips = sources.filter((source) => !inputs.has(source.task))
    const result = this.#merge(
      tips.map((tip) => tip.sha),
      decision.gate.id,
      run,
    )
    if (result) {
      ensure(run(['ls-tree', '-r', '--name-only', result]).out === snapshotFiles.join('\n'))
      for (const source of sources) {
        run(['merge-base', '--is-ancestor', source.sha, result])
        ensure(
          run(['show', result + ':' + moduleFile(plan, source.task)]).out ===
            String(expected[source.task]),
        )
      }
    }
    return result
  }
  #localObjects() {
    const objects = directory(join(this.toy.repo, '.git', 'objects'))
    const info = directory(join(objects, 'info'))
    ensure(!lstatSync(join(info, 'alternates'), { throwIfNoEntry: false }))
  }
  // The invoice has at most eight attempts, one dependency merge and one seed.
  // Limit traversal and validate the uncompressed sizes before creating a pack.
  #approvedObjects(plan: Plan) {
    const gate = plan.decision?.gate
    if (!gate) throw new Error('Approval required')
    this.#localObjects()
    this.signal?.throwIfAborted()
    const ids = this.#git(
      'rev-list',
      '--objects',
      '--no-object-names',
      '--max-count=11',
      ...gate.sources.map((source) => oid(source.sha)),
      '--',
    )
      .split('\n')
      .map(oid)
    ensure(ids.length <= 32 && ids.includes(gate.baseSha))
    ensure(plan.reviews.every((review) => ids.includes(review.sha)))
    const input = ids.join('\n') + '\n'
    this.signal?.throwIfAborted()
    const rows = git(this.toy.repo, ['cat-file', '--batch-check'], input).out.split('\n')
    ensure(rows.length === ids.length)
    let bytes = 0
    let commits = 0
    for (const [index, row] of rows.entries()) {
      const { id, type, size } = objectHeader(row)
      ensure(id === ids[index])
      bytes += size
      if (type === 'commit') commits++
    }
    // No additional history beyond the seed, reviews and pinned dependency merge.
    ensure(commits === plan.reviews.length + 2 && commits <= 10 && bytes <= gitBufferBytes)
    return input
  }

  // Even an existing object can be freshened by Git during reconstruction.
  // Transfer only the checked list, with no shared inodes or object lookup paths.
  #reconstruct(plan: Plan) {
    const input = this.#approvedObjects(plan)
    this.signal?.throwIfAborted()
    const pack = gitBytes(
      this.toy.repo,
      ['pack-objects', '--stdout', '--no-reuse-object', '--window=0', '--threads=1'],
      input,
    ).out
    const scratch = mkdtempSync(join(this.root, '.reconcile-'))
    try {
      const run: RunGit = (args, allowed) => {
        this.signal?.throwIfAborted()
        return git(scratch, args, undefined, allowed)
      }
      run(['init', '--bare', '--template=', '--object-format=sha1', '-q'])
      this.signal?.throwIfAborted()
      gitBytes(
        scratch,
        ['index-pack', '--stdin', '--strict', '--threads=1', '--max-input-size=' + gitBufferBytes],
        pack,
      )
      return this.#candidate(plan, run)
    } finally {
      rmSync(scratch, { recursive: true })
    }
  }
  // Read the original commit, root tree and all five blobs without checkout
  // filters. Verify each batch header again before hashing its raw bytes.
  #readableSnapshot(sha: string, files = snapshotFiles) {
    try {
      this.#localObjects()
      const specs = [oid(sha), sha + '^{tree}', ...files.map((file) => sha + ':' + file)]
      const input = specs.join('\n') + '\n'
      this.signal?.throwIfAborted()
      const rows = git(this.toy.repo, ['cat-file', '--batch-check'], input).out.split('\n')
      ensure(rows.length === specs.length)
      const objects = rows.map((row, i) => {
        const { id, type: actual, size } = objectHeader(row)
        const type = i === 0 ? 'commit' : i === 1 ? 'tree' : 'blob'
        ensure(actual === type)
        ensure(i !== 0 || id === sha)
        return { id, type, size, header: Buffer.from(row + '\n') }
      })
      this.signal?.throwIfAborted()
      const { out } = gitBytes(this.toy.repo, ['cat-file', '--batch'], input)
      let offset = 0
      for (const { id, type, size, header } of objects) {
        ensure(out.subarray(offset, offset + header.length).equals(header))
        offset += header.length
        ensure(objectId(type, out.subarray(offset, offset + size)) === id)
        offset += size
        ensure(out[offset] === 10)
        offset++
      }
      return offset === out.length
    } catch {
      this.signal?.throwIfAborted()
      return false
    }
  }
  protected publicationPaths(plan: Plan): { checkouts: string[]; evidence: string[] } {
    return {
      checkouts: [this.toy.repo, ...plan.reviews.map((job) => this.#path(job))],
      evidence: [],
    }
  }
  #publicationSnapshot(plan: Plan) {
    const { checkouts, evidence } = this.publicationPaths(plan)
    return [...checkouts, ...evidence].flatMap((root) => {
      if (!lstatSync(root).isDirectory()) throw new ReplacedCheckout()
      const paths = [
        root,
        ...readdirSync(directory(root))
          .filter((file) => file !== '.git' || root !== this.toy.repo)
          .map((file) => join(root, file)),
      ]
      if (checkouts.includes(root)) {
        // A linked worktree's index lives in the common repository, outside the checkout.
        const metadata = lstatSync(join(root, '.git'))
        if (root === this.toy.repo ? !metadata.isDirectory() : !metadata.isFile())
          throw new ReplacedCheckout()
        const index = git(root, ['rev-parse', '--path-format=absolute', '--git-path', 'index']).out
        const common = join(this.toy.repo, '.git')
        const expected = root === this.toy.repo ? common : join(common, 'worktrees')
        const parent = directory(dirname(index))
        ensure(
          (root === this.toy.repo ? parent : dirname(parent)) === expected &&
            index === join(parent, 'index'),
        )
        if (!lstatSync(index).isFile()) throw new ReplacedCheckout()
        paths.push(index)
      }
      return paths.map((path) => {
        const stat = lstatSync(path, { bigint: true })
        return [path, [stat.dev, stat.ino, stat.ctimeNs].map(String)]
      })
    })
  }
  #digest(snapshot: unknown) {
    return 'v2:' + createHash('sha256').update(JSON.stringify(snapshot)).digest('hex')
  }
  publicationDigest(plan: Plan) {
    return this.#digest(this.#publicationSnapshot(plan))
  }
  protected publishCandidate(cwd: string, fd: number, input: unknown): 'observe' | 'rejected' {
    const result = spawnSync('/usr/bin/python3', [publishScript], {
      cwd: directory(cwd),
      env: fixtureEnv,
      timeout: 5000,
      stdio: ['pipe', 'ignore', 'ignore', fd],
      input: JSON.stringify(input),
    })
    return !result.error && result.status === 2 ? 'rejected' : 'observe'
  }
  #observePublication(plan: Plan): string | null {
    const gate = plan.gate
    // Legacy approvals have no evidence about the index. Do not infer a mutation
    // from a schema change or compensate a publication on that basis.
    if (!gate?.candidateSha || !plan.snapshot?.startsWith('v2:')) return null
    return withFixtureLock(
      this.root,
      (fd) => {
        const current = this.target()
        if (!current) return null
        if (current !== gate.candidateSha) return 'invalidated'
        // The SHA alone cannot prove which decision created this ref.
        const evidence = this.#git('reflog', 'show', '-1', '--format=%H %gs', destination)
        if (evidence !== current + ' forgecrade-' + gate.id) return null
        const matches = () => {
          try {
            return this.publicationDigest(plan) === plan.snapshot
          } catch (error) {
            if (error instanceof ReplacedCheckout) return false
            if (
              error instanceof Error &&
              'code' in error &&
              (error.code === 'ENOENT' || error.code === 'ENOTDIR')
            )
              return false
            throw error
          }
        }
        if (matches()) {
          if (
            !this.#readableSnapshot(
              current,
              snapshotFiles.filter((f) => f !== 'summary.txt'),
            )
          )
            return null
          if (this.target() !== current) return null
          if (matches()) return current
        }
        // A publication interrupted before the final check must compensate on restart too.
        git(
          this.toy.repo,
          ['update-ref', '--no-deref', '-d', destination, current],
          undefined,
          [0],
          fd,
        )
        return 'invalidated'
      },
      this.signal,
    )
  }
  integrate(plan: Plan, now: () => number, owner: boolean): string | null {
    const gate = plan.gate
    if (
      !gate ||
      plan.status !== 'approved' ||
      plan.decision?.choice !== 'approve' ||
      !same(plan.decision.gate, gate) ||
      !same(requestIntegration(plan, gate.id, gate.expiresAt - approvalLifetimeMs), gate)
    )
      throw new Error('Approval required')
    let current: string | undefined
    try {
      current = this.target()
    } catch (error) {
      if (error instanceof SymbolicDestination) return 'invalidated'
      throw error
    }
    if (gate.candidateSha) {
      if (current) return owner ? 'invalidated' : this.#observePublication(plan)
      let attempted = false
      const check = () => {
        this.signal?.throwIfAborted()
        if (this.testedCandidate(plan).sha !== gate.candidateSha || now() >= gate.expiresAt)
          throw new ExpiredGate()
      }
      try {
        if (!owner) {
          check()
          return null
        }
        const total = gate.sources.find((job) => job.task === 'total')
        ensure(total?.sha === gate.candidateSha)
        if (!total) return 'invalidated'
        const refs = plan.reviews.map((review) => {
          if (!review.turn) throw new Error('Missing agent worktree')
          return (
            'verify refs/heads/' +
            agentBranch(plan.seed.run + '-' + name(review), plan.seed.dispatchVersion) +
            ' ' +
            oid(review.turn.inputSha)
          )
        })
        refs.push(
          'verify refs/heads/' +
            agentBranch(plan.seed.run + '-review', plan.seed.dispatchVersion) +
            ' ' +
            gate.candidateSha,
        )
        const updates = [
          'verify refs/heads/main ' + oid(gate.baseSha),
          'verify HEAD ' + oid(gate.candidateSha),
          ...refs,
          'create ' + destination + ' ' + oid(gate.candidateSha),
        ].join('\n')
        const outcome = withFixtureLock(
          this.root,
          (fd) => {
            const snapshot = this.#publicationSnapshot(plan)
            ensure(this.#digest(snapshot) === plan.snapshot)
            check()
            attempted = true
            return this.publishCandidate(this.#path(total), fd, {
              snapshot,
              updates,
              options: gitOptions,
              expiresAt: gate.expiresAt,
              gate: gate.id,
            })
          },
          this.signal,
        )
        if (outcome === 'rejected' && !this.target()) return 'invalidated'
      } catch {
        this.signal?.throwIfAborted()
        if (!attempted) return 'invalidated'
      }
      try {
        return this.#observePublication(plan)
      } catch {
        this.signal?.throwIfAborted()
        return null
      }
    }
    // Reconcile a published effect from approved objects even if a checkout has since changed.
    if (current) {
      if (owner) return 'invalidated'
      try {
        if (current !== this.#reconstruct(plan)) return 'invalidated'
      } catch (error) {
        // A missing blob can also interrupt traversal of the approved sources.
        if (!this.#readableSnapshot(current)) return null
        throw error
      }
      return this.#readableSnapshot(current) && this.target() === current ? current : null
    }
    try {
      this.verify(plan)
    } catch {
      return 'invalidated'
    }
    if (!owner) return this.#reconstruct(plan) ? null : 'conflict'
    const check = () => {
      this.signal?.throwIfAborted()
      if (now() >= gate.expiresAt) throw new ExpiredGate()
    }
    try {
      const sha = this.#candidate(plan, (args, allowed) =>
        this.#write(this.toy.repo, args, check, undefined, allowed),
      )
      if (!sha) return 'conflict'
      this.#write(
        this.toy.repo,
        ['update-ref', '--no-deref', '--stdin'],
        check,
        'verify refs/heads/main ' +
          oid(plan.seed.baseSha) +
          '\ncreate ' +
          destination +
          ' ' +
          oid(sha) +
          '\n',
      )
      return this.#readableSnapshot(sha) && this.target() === sha ? sha : null
    } catch (error) {
      if (error instanceof ExpiredGate) return 'invalidated'
      throw error
    }
  }
}
