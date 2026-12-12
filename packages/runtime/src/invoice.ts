import { spawnSync } from 'node:child_process'
import { existsSync, lstatSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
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
import { directory, ensure, env, gitOptions, regular, ToyRepository } from './toy.js'

const fixtureEnv = {
  ...env,
  GIT_NO_REPLACE_OBJECTS: '1',
  GIT_AUTHOR_NAME: 'Fixture',
  GIT_AUTHOR_EMAIL: 'fixture@example.invalid',
  GIT_COMMITTER_NAME: 'Fixture',
  GIT_COMMITTER_EMAIL: 'fixture@example.invalid',
  GIT_AUTHOR_DATE: '2000-01-01T00:00:00Z',
  GIT_COMMITTER_DATE: '2000-01-01T00:00:00Z',
}
function git(cwd: string, args: string[], input?: string, allowed = [0]) {
  const result = spawnSync('git', [...gitOptions, ...args], {
    cwd: directory(cwd),
    env: fixtureEnv,
    input,
    stdio: [input ? 'pipe' : 'ignore', 'pipe', 'pipe'],
    encoding: 'utf8',
    timeout: 5000,
    maxBuffer: 65536,
  })
  ensure(!result.error && result.status !== null && allowed.includes(result.status))
  return { code: result.status, out: result.stdout.trimEnd() }
}
function oid(value: string) {
  ensure(/^[0-9a-f]{40}$/.test(value))
  return value
}
function moduleFile(plan: Plan, task: ModuleId) {
  return (plan.seed.scenario === 'conflict' && task === 'summary' ? 'total' : task) + '.txt'
}
function name(job: Job) {
  return job.task + '-' + job.attempt
}

// Independent acceptance values for the synthetic invoice.
const expected = { net: 100, tax: 22, total: 122, summary: 200 }

export class InvoiceRepository {
  readonly toy: ToyRepository
  constructor(
    readonly root: string,
    private readonly signal?: AbortSignal,
  ) {
    this.toy = new ToyRepository(root)
  }
  provision() {
    const base = this.toy.provision()
    this.toy.assertReady(base)
    ensure(!this.target())
    return base
  }
  #git(...args: string[]) {
    return git(this.toy.repo, args).out
  }
  target() {
    ensure(git(this.toy.repo, ['symbolic-ref', '-q', destination], undefined, [0, 1]).code === 1)
    const result = git(
      this.toy.repo,
      ['rev-parse', '--quiet', '--verify', destination],
      undefined,
      [0, 1],
    )
    return result.code === 1 ? undefined : oid(result.out)
  }
  #merge(parents: string[], message: string) {
    const [left, right] = parents
    if (!left || !right || parents.length !== 2) throw new Error('Invalid inputs')
    const result = git(
      this.toy.repo,
      ['merge-tree', '--write-tree', oid(left), oid(right)],
      undefined,
      [0, 1],
    )
    if (result.code === 1) return null
    return oid(this.#git('commit-tree', oid(result.out), '-p', left, '-p', right, '-m', message))
  }
  #input(job: Job) {
    if (job.parents.length === 1 && job.parents[0]) return oid(job.parents[0])
    const sha = this.#merge(job.parents, 'Pinned dependencies')
    if (!sha) throw new Error('Incompatible dependencies')
    return sha
  }
  #path(job: Job) {
    return join(this.root, name(job))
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
          .includes('worktree ' + path) &&
        local('status', '--porcelain', '--untracked-files=all', '--ignored') === '',
    )
    return oid(local('rev-parse', 'HEAD'))
  }
  prepare(job: Job) {
    this.signal?.throwIfAborted()
    const path = this.#path(job)
    const input = this.#input(job)
    ensure(!existsSync(path))
    this.#git('worktree', 'add', '-q', '--detach', path, input)
    ensure(this.#head(job) === input)
  }
  async compute(plan: Plan, job: Job) {
    const path = this.#path(job)
    const defect =
      job.attempt === 1 ? 'initial' : plan.seed.scenario === 'exhausted' ? 'persistent' : 'none'
    this.signal?.throwIfAborted()
    const worker = new Worker(new URL('./invoice-worker.js', import.meta.url), {
      env,
      execArgv: [],
      workerData: { path: directory(path), task: job.task, defect },
    })
    try {
      const timeout = AbortSignal.timeout(5000)
      const signal = this.signal ? AbortSignal.any([this.signal, timeout]) : timeout
      const [value] = await once(worker, 'message', { signal })
      if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value > 999)
        throw new Error('Invalid result')
      return value + '\n'
    } finally {
      await worker.terminate()
    }
  }
  commit(plan: Plan, job: Job, value: string) {
    this.signal?.throwIfAborted()
    ensure(this.#head(job) === this.#input(job) && /^\d{1,3}\n$/.test(value))
    const path = this.#path(job)
    const file = moduleFile(plan, job.task)
    const output = join(path, file)
    if (job.attempt === 2) regular(output, this.#git('show', this.#input(job) + ':' + file) + '\n')
    writeFileSync(output, value, { flag: job.attempt === 1 ? 'wx' : 'w', mode: 0o644 })
    git(path, ['add', '--', file])
    git(path, ['commit', '-qm', plan.seed.run + ' ' + name(job)])
  }
  #scopeVote(input: string, sha: string, file: string) {
    const changed = this.#git('diff', '--no-ext-diff', '--name-only', input, sha, '--')
    return {
      sha,
      pass: changed === file && this.#git('ls-tree', sha, '--', file).startsWith('100644 blob '),
    }
  }
  #arithmeticVote(sha: string, file: string, task: ModuleId) {
    const content = this.#git('show', sha + ':' + file)
    return { sha, pass: content === String(expected[task]) }
  }
  // The two reviewers read the same immutable object independently.
  review(plan: Plan, job: Job): Review {
    const sha = this.#head(job)
    const input = this.#input(job)
    ensure(
      this.#git('show', '-s', '--format=%P', sha) === input &&
        this.#git('show', '-s', '--format=%s', sha) === plan.seed.run + ' ' + name(job),
    )
    const file = moduleFile(plan, job.task)
    const content = this.#git('show', sha + ':' + file)
    ensure(/^\d{1,3}$/.test(content))
    const output = join(this.#path(job), file)
    regular(output, content + '\n')
    ensure((lstatSync(output).mode & 0o111) === 0)
    const scope = this.#scopeVote(input, sha, file)
    const arithmetic = this.#arithmeticVote(sha, file, job.task)
    return { ...job, sha, scope, arithmetic }
  }
  verify(plan: Plan) {
    ensure(this.toy.original() === plan.seed.baseSha)
    for (const review of plan.reviews) {
      const { task, attempt, parents } = review
      ensure(same(this.review(plan, { task, attempt, parents }), review))
    }
  }
  #candidate(plan: Plan) {
    const decision = plan.decision
    if (plan.status !== 'approved' || decision?.choice !== 'approve')
      throw new Error('Approval required')
    const sources = decision.gate.sources
    const tips = sources.filter(
      (source) => !sources.some((other) => other.parents.includes(source.sha)),
    )
    const result = this.#merge(
      tips.map((tip) => tip.sha),
      decision.gate.id,
    )
    if (result) {
      ensure(
        this.#git('ls-tree', '-r', '--name-only', result) ===
          'README.md\nnet.txt\nsummary.txt\ntax.txt\ntotal.txt',
      )
      for (const source of sources) {
        this.#git('merge-base', '--is-ancestor', source.sha, result)
        ensure(
          this.#git('show', result + ':' + moduleFile(plan, source.task)) ===
            String(expected[source.task]),
        )
      }
    }
    return result
  }
  integrate(plan: Plan, now: () => number, owner: boolean) {
    const gate = plan.gate
    if (
      !gate ||
      plan.status !== 'approved' ||
      plan.decision?.choice !== 'approve' ||
      !same(plan.decision.gate, gate) ||
      !same(requestIntegration(plan, gate.id, gate.expiresAt - approvalLifetimeMs), gate)
    )
      throw new Error('Approval required')
    try {
      this.verify(plan)
    } catch {
      return 'invalidated'
    }
    const current = this.target()
    if (owner && current) return 'invalidated'
    const sha = this.#candidate(plan)
    if (!sha) return current ? 'invalidated' : 'conflict'
    // After an interrupted operation only reconcile, never replay the write.
    if (!owner) return current === sha ? sha : current ? 'invalidated' : null
    this.signal?.throwIfAborted()
    if (now() >= gate.expiresAt) return 'invalidated'
    git(
      this.toy.repo,
      ['update-ref', '--no-deref', '--stdin'],
      'verify refs/heads/main ' +
        oid(plan.seed.baseSha) +
        '\ncreate ' +
        destination +
        ' ' +
        oid(sha) +
        '\n',
    )
    ensure(this.target() === sha)
    return sha
  }
}
