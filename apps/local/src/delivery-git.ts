import { spawn } from 'node:child_process'
import { addAbortListener } from 'node:events'
import { createHash } from 'node:crypto'
import { lstatSync, readFileSync, readdirSync } from 'node:fs'
import { dirname, join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'
import type { DecisionIntentV1 } from '@forgecrade/contracts'
import { directory, ensure, env, gitOptions, regular } from '@forgecrade/runtime'
import { dagGitCommand } from './work-git.js'
import type { DagGit, GitEvidence } from './dag-git.js'

type Snapshot = ReadonlyMap<string, Buffer>
type Stamp = [string, string[]]
const publishScript = fileURLToPath(new URL('../../../scripts/publish-invoice.py', import.meta.url))
const zero = '0'.repeat(40)

function indexRows(snapshot: Snapshot) {
  return [...snapshot]
    .sort(([a], [b]) => (a < b ? -1 : 1))
    .map(([file, bytes]) => {
      const blob = createHash('sha1')
        .update('blob ' + bytes.length + '\0')
        .update(bytes)
        .digest('hex')
      return 'H 100644 ' + blob + ' 0\t' + file + '\0'
    })
    .join('')
}

export class DeliveryGit {
  private readonly paths = new Set<string>()

  constructor(
    private readonly root: string,
    private readonly git: DagGit,
    private readonly signal: AbortSignal,
  ) {}

  private async run(...args: string[]) {
    return (await dagGitCommand(this.git.repo, args, this.signal)).toString()
  }

  private walk(root: string, limit: number, entry: (path: string, folder: boolean) => boolean) {
    const pending = [directory(root)]
    while (pending.length) {
      this.signal.throwIfAborted()
      const current = pending.pop()
      if (!current) break
      for (const name of readdirSync(current)) {
        const path = join(current, name)
        const info = lstatSync(path)
        ensure(--limit >= 0)
        if (!entry(path, info.isDirectory())) continue
        ensure(info.isDirectory() || (info.isFile() && info.nlink === 1))
        this.paths.add(path)
        if (info.isDirectory()) pending.push(path)
      }
    }
  }

  async checkout(snapshot: Snapshot, head: string, attemptId?: string) {
    const path = attemptId ? join(this.root, attemptId) : this.git.repo
    const metadata = attemptId
      ? join(this.git.repo, '.git', 'worktrees', attemptId)
      : join(this.git.repo, '.git')
    directory(metadata)
    if (attemptId) {
      regular(join(path, '.git'), 'gitdir: ' + metadata + '\n')
      regular(join(metadata, 'commondir'), '../..\n')
      regular(join(metadata, 'gitdir'), join(path, '.git') + '\n')
      this.paths.add(join(path, '.git'))
      this.paths.add(join(metadata, 'commondir'))
      this.paths.add(join(metadata, 'gitdir'))
    }
    const headFile = join(metadata, 'HEAD')
    regular(headFile, attemptId ? head + '\n' : 'ref: refs/heads/main\n')
    this.paths.add(headFile)
    const index = join(metadata, 'index')
    const info = lstatSync(index)
    ensure(info.isFile() && info.nlink === 1)
    this.paths.add(index)
    const rows = await dagGitCommand(path, ['ls-files', '-v', '--stage', '-z'], this.signal)
    ensure(rows.toString() === indexRows(snapshot))
    const directories = new Set([...snapshot.keys()].map((file) => dirname(file)))
    const files = new Set(snapshot.keys())
    this.paths.add(path)
    this.walk(path, 64, (entry, folder) => {
      if (entry === join(path, '.git')) return false
      const file = relative(path, entry)
      if (folder) ensure(directories.has(file))
      else {
        const content = snapshot.get(file)
        ensure(files.delete(file) && content !== undefined)
        if (!content) throw new Error('Unverified file')
        regular(entry, content.toString('utf8'))
        ensure((lstatSync(entry).mode & 0o111) === 0)
      }
      return true
    })
    ensure(!files.size)
  }

  async verify(evidence: GitEvidence) {
    await this.git.verify(evidence)
    const ref = 'refs/forgecrade/attempts/' + evidence.attemptId
    const file = join(this.git.repo, '.git', ref)
    regular(file, evidence.sha + '\n')
    this.paths.add(file)
  }

  async input(sha: string, parentShas: string[], baseSha: string) {
    let current = sha
    for (const right of parentShas.slice(1).reverse()) {
      const row = await this.run('show', '-s', '--format=%P', current)
      const [left] = row.split(' ')
      if (!left || !/^[a-f0-9]{40}$/.test(left) || row !== left + ' ' + right + '\n')
        throw new Error('Unverified join')
      current = left
    }
    ensure(current === (parentShas[0] ?? baseSha))
  }

  async parent(sha: string, input: string) {
    ensure((await this.run('show', '-s', '--format=%P', sha)) === input + '\n')
  }

  async patch(base: string, sha: string) {
    const patch = await this.run(
      'diff',
      '--no-ext-diff',
      '--no-textconv',
      '--no-color',
      '--no-renames',
      '--diff-algorithm=myers',
      '--no-indent-heuristic',
      '--abbrev=7',
      '-U3',
      base,
      sha,
      '--',
    )
    ensure(patch.length > 0 && patch.length <= 196608)
    return patch
  }

  async ref(base: string, destination: string, decision?: DecisionIntentV1) {
    const listing = await this.run(
      'for-each-ref',
      '--format=%(refname) %(objectname) %(symref)',
      'refs/heads',
      'refs/forgecrade/delivery',
    )
    const main = 'refs/heads/main ' + base + ' \n'
    const log = join(this.git.repo, '.git', 'logs', destination)
    const target = join(this.git.repo, '.git', destination)
    if (
      listing === main &&
      !lstatSync(log, { throwIfNoEntry: false }) &&
      !lstatSync(target, { throwIfNoEntry: false })
    )
      return false
    ensure(
      decision !== undefined &&
        listing === destination + ' ' + decision.candidateSha + ' \n' + main,
    )
    if (!decision) throw new Error('Unverified ref')
    regular(target, decision.candidateSha + '\n')
    const info = lstatSync(log)
    ensure(info.isFile() && info.nlink === 1 && info.size <= 256)
    const line = readFileSync(log, 'utf8')
    const columns = line.split('\t')
    const prefix = zero + ' ' + decision.candidateSha + ' Forgecrade <workflow@example.invalid> '
    ensure(
      columns.length === 2 &&
        columns[0]?.startsWith(prefix) === true &&
        /^[0-9]+ [+-][0-9]{4}$/.test(columns[0].slice(prefix.length)) &&
        columns[1] === 'forgecrade-' + decision.decisionId + '\n',
    )
    ensure(
      (await this.run('reflog', 'show', '--format=%H %gs', destination)) ===
        decision.candidateSha + ' forgecrade-' + decision.decisionId + '\n',
    )
    return true
  }

  stamp(source: string, sourceBranch: string, base: string): Stamp[] {
    const sourceRef = join(directory(join(source, '.git')), 'refs', 'heads', sourceBranch)
    directory(dirname(sourceRef))
    regular(sourceRef, base + '\n')
    const own = join(this.git.repo, '.git')
    const main = join(own, 'refs', 'heads', 'main')
    regular(main, base + '\n')
    this.paths.add(sourceRef)
    this.paths.add(main)
    for (const metadata of [own, join(source, '.git')]) {
      this.paths.add(join(metadata, 'config'))
      this.paths.add(join(metadata, 'objects'))
      this.walk(join(metadata, 'objects'), 4096, () => true)
    }
    return [...this.paths].map((path) => {
      const stat = lstatSync(path, { bigint: true })
      return [path, [String(stat.dev), String(stat.ino), String(stat.ctimeNs)]]
    })
  }

  async publish(decision: DecisionIntentV1, snapshot: Stamp[], fd: number) {
    const request = {
      gate: decision.decisionId,
      expiresAt: decision.expiresAt,
      inheritLock: true,
      options: [
        ...gitOptions,
        '-c',
        'user.name=Forgecrade',
        '-c',
        'user.email=workflow@example.invalid',
      ],
      snapshot,
      updates:
        'verify refs/heads/main ' +
        decision.baseSha +
        '\noption no-deref\ncreate ' +
        decision.destination +
        ' ' +
        decision.candidateSha,
    }
    const signal = AbortSignal.any([this.signal, AbortSignal.timeout(5_000)])
    signal.throwIfAborted()
    return new Promise<number | null>((resolve, reject) => {
      const child = spawn('/usr/bin/python3', [publishScript], {
        cwd: directory(this.git.repo),
        env: { ...env, GIT_NO_REPLACE_OBJECTS: '1', GIT_NO_LAZY_FETCH: '1' },
        detached: true,
        stdio: ['pipe', 'ignore', 'ignore', fd],
      })
      const cancellation = addAbortListener(signal, () => {
        if (child.pid === undefined) return
        try {
          process.kill(-child.pid, 'SIGKILL')
        } catch {
          child.kill('SIGKILL')
        }
      })
      let launchError: Error | undefined
      child.once('error', (error) => {
        launchError = error
      })
      child.once('close', (code) => {
        cancellation[Symbol.dispose]()
        if (signal.aborted) reject(new PublishInterrupted())
        else if (launchError) reject(launchError)
        else resolve(code)
      })
      child.stdin?.on('error', () => {
        /* Close and on-disk evidence determine the outcome. */
      })
      child.stdin?.end(JSON.stringify(request))
    })
  }
}

export class PublishInterrupted extends Error {}
