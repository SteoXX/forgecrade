import {
  closeSync,
  constants,
  fstatSync,
  ftruncateSync,
  openSync,
  readSync,
  writeFileSync,
} from 'node:fs'
import { basename, dirname, join } from 'node:path'
import { CaseV1, type AttemptV1 } from '@forgecrade/contracts'
import { previewDigest } from '@forgecrade/domain'
import { directory, ensure } from '@forgecrade/runtime'
import { dagGitCommand, WorkGitError } from './work-git.js'

export class DagCollision extends Error {}

type Edit = { path: string; before: string; text: string }
export type GitEvidence = { sha: string; attemptId: string }
const ref = (attemptId: string) => 'refs/forgecrade/attempts/' + attemptId
const sha = (value: string) => CaseV1.shape.baseSha.parse(value)

export class DagGit {
  readonly repo: string

  constructor(
    private readonly root: string,
    private readonly base: string,
    private readonly signal: AbortSignal,
    private readonly guard: () => Promise<void>,
  ) {
    this.repo = join(root, 'repo')
  }

  private async run(repo: string, args: string[], write = false) {
    if (write) await this.guard()
    this.signal.throwIfAborted()
    return (await dagGitCommand(repo, args, this.signal)).toString().trimEnd()
  }

  async input(parents: GitEvidence[]) {
    for (const parent of parents) await this.verify(parent)
    let input = parents[0]?.sha ?? this.base
    for (const parent of parents.slice(1)) {
      if (input === parent.sha) continue
      let tree: string
      try {
        tree = sha(
          await this.run(this.repo, ['merge-tree', '--write-tree', input, parent.sha], true),
        )
      } catch (error) {
        if (error instanceof WorkGitError && error.exit === 1) throw new DagCollision()
        throw error
      }
      input = sha(
        await this.run(
          this.repo,
          ['commit-tree', tree, '-p', input, '-p', parent.sha, '-m', 'Join verified tasks'],
          true,
        ),
      )
    }
    return input
  }

  async verify({ attemptId, sha }: GitEvidence) {
    ensure((await this.run(this.repo, ['show-ref', '--verify', '--hash', ref(attemptId)])) === sha)
  }

  async read(input: string, path: string) {
    this.signal.throwIfAborted()
    return dagGitCommand(this.repo, ['cat-file', 'blob', sha(input) + ':' + path], this.signal)
  }

  async checkout(attempt: AttemptV1) {
    const path = join(this.root, attempt.attemptId)
    await this.run(
      this.repo,
      ['worktree', 'add', '--detach', '--quiet', path, attempt.inputSha],
      true,
    )
    ensure((await this.run(path, ['rev-parse', 'HEAD'])) === attempt.inputSha)
    ensure(
      (await this.run(path, ['status', '--porcelain', '--untracked-files=all', '--ignored'])) ===
        '',
    )
    return directory(path)
  }

  async write(attempt: AttemptV1, path: string, edits: Edit[]) {
    ensure(path === join(this.root, attempt.attemptId))
    ensure((await this.run(path, ['rev-parse', 'HEAD'])) === attempt.inputSha)
    for (const edit of edits) {
      ensure(Buffer.from(edit.text).toString('utf8') === edit.text)
      const file = join(path, edit.path)
      const target = join(directory(dirname(file)), basename(file))
      await this.guard()
      const fd = openSync(target, constants.O_RDWR | constants.O_NOFOLLOW)
      try {
        const stat = fstatSync(fd)
        ensure(stat.isFile() && stat.nlink === 1 && stat.size <= 16384)
        // The clean checkout was checked before the peer was dispatched. Check
        // the actual file again before overwriting a possible local draft.
        const content = Buffer.alloc(stat.size)
        ensure(readSync(fd, content, 0, content.length, 0) === content.length)
        ensure(previewDigest(content) === edit.before)
        await this.guard()
        ftruncateSync(fd, 0)
        writeFileSync(fd, edit.text, { encoding: 'utf8' })
      } finally {
        closeSync(fd)
      }
    }
    const names = edits.map(({ path }) => path)
    const changes = (await this.run(path, ['diff', '--name-only', 'HEAD', '--'])).split('\n')
    ensure(changes.length === names.length && changes.every((name) => names.includes(name)))
    ensure((await this.run(path, ['ls-files', '--others', '--directory'])) === '')
    await this.run(path, ['--literal-pathspecs', 'add', '--', ...names], true)
    const tree = sha(await this.run(path, ['write-tree'], true))
    const result = sha(
      await this.run(
        path,
        ['commit-tree', tree, '-p', attempt.inputSha, '-m', 'Offline task ' + attempt.nodeId],
        true,
      ),
    )
    const actual = await this.diff(attempt.inputSha, result)
    ensure(actual.length === names.length && actual.every((name) => names.includes(name)))
    for (const edit of edits)
      ensure((await this.read(result, edit.path)).equals(Buffer.from(edit.text)))
    ensure((await this.run(path, ['show', '-s', '--format=%P', result])) === attempt.inputSha)
    await this.keep(attempt.attemptId, result)
    return { sha: result, paths: actual }
  }

  async keep(attemptId: string, result: string) {
    await this.run(this.repo, ['update-ref', ref(attemptId), sha(result), ''], true)
  }

  async diff(input: string, result: string) {
    const paths = await this.run(this.repo, [
      'diff',
      '--no-ext-diff',
      '--no-textconv',
      '--name-only',
      sha(input),
      sha(result),
      '--',
    ])
    return paths ? paths.split('\n') : []
  }
}
