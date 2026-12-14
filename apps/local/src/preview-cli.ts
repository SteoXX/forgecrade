import { closeSync, constants, fstatSync, lstatSync, mkdirSync, openSync, readSync } from 'node:fs'
import { join, resolve, sep } from 'node:path'
import {
  CaseV1,
  CorrectionTapeV1,
  DeliveryResponseV1,
  ExecutionResultV1,
  ExecutionTapeV1,
  PreviewBriefV1,
  PreviewDigest,
  PreviewId,
  PreviewKey,
  PreviewManifestV1,
  PreviewResponseV1,
} from '@forgecrade/contracts'
import { PreviewError, previewDigest } from '@forgecrade/domain'
import { directory } from '@forgecrade/runtime'
import { PreviewJournal } from '@forgecrade/store'
import { planPreview, PreviewProjects } from './preview.js'
import { runDelivery, stopDelivery, type DeliveryCommand } from './delivery.js'
import { executeDag, executionResult, reconcileDag, stopDag } from './dag.js'

export const previewCommands = [
  'plan-preview-context',
  'plan-preview',
  'plan-preview-read',
  'plan-preview-status',
  'plan-preview-events',
  'plan-preview-confirm',
  'plan-run',
  'plan-run-status',
  'plan-run-stop',
  'plan-run-reconcile',
  'plan-review-context',
  'plan-review',
  'plan-correct',
  'plan-decide',
  'plan-delivery-status',
  'plan-delivery-stop',
  'plan-delivery-reconcile',
] as const
type Command = (typeof previewCommands)[number]

function jsonFile(path: string) {
  const maxBytes = 262_144
  const fd = openSync(
    resolve(path),
    constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK,
  )
  try {
    const stat = fstatSync(fd)
    if (!stat.isFile() || stat.size > maxBytes) throw new PreviewError('invalid_input')
    const buffer = Buffer.alloc(maxBytes + 1)
    let total = 0
    while (total < buffer.length) {
      const count = readSync(fd, buffer, total, buffer.length - total, null)
      if (!count) break
      total += count
    }
    const bytes = buffer.subarray(0, total)
    const source = bytes.toString('utf8')
    if (total > maxBytes || !Buffer.from(source).equals(bytes))
      throw new PreviewError('invalid_input')
    const value: unknown = JSON.parse(source)
    // In valid JSON, a string immediately followed by a colon is an object key.
    // Re-serialization emits one key per own property, exposing duplicate keys.
    const keys = (json: string) =>
      [...json.matchAll(/"(?:[^"\\]|\\.)*"(\s*:)?/g)].filter((match) => match[1]).length
    if (keys(source) !== keys(JSON.stringify(value))) throw new PreviewError('invalid_input')
    return { value, digest: previewDigest(bytes) }
  } finally {
    closeSync(fd)
  }
}

function input(briefPath: string, manifestPath: string) {
  try {
    const brief = jsonFile(briefPath)
    const manifest = jsonFile(manifestPath)
    return {
      brief: PreviewBriefV1.parse(brief.value),
      manifest: PreviewManifestV1.parse(manifest.value),
      briefDigest: brief.digest,
      suiteDigest: manifest.digest,
    }
  } catch {
    throw new PreviewError('invalid_input')
  }
}

function projects(root: string, application: string) {
  try {
    return new PreviewProjects(directory(resolve(root)), application)
  } catch {
    throw new PreviewError('repository_unavailable')
  }
}

function journal(
  state: string,
  mode: 'create' | 'read' | 'confirm' | 'execute' | 'deliver',
  projectRoot?: string,
) {
  const path = resolve(state)
  // The explicitly selected private state must be outside the authorized project area.
  if (projectRoot && (path === projectRoot || path.startsWith(projectRoot + sep)))
    throw new PreviewError('invalid_input')
  try {
    if (mode === 'create') {
      // Check the parent before creating anything so symlink ancestors cannot redirect a write.
      directory(resolve(path, '..'))
      mkdirSync(path, { mode: 0o700, recursive: true })
    }
    const info = lstatSync(path, { throwIfNoEntry: false })
    if (!info) throw new PreviewError('unknown_preview')
    directory(path)
  } catch (error) {
    if (error instanceof PreviewError) throw error
    throw new PreviewError('invalid_input')
  }
  const file = join(path, 'preview.sqlite')
  for (const suffix of ['', '-wal', '-shm', '-journal']) {
    const info = lstatSync(file + suffix, { throwIfNoEntry: false })
    if (!info && !suffix && mode !== 'create') throw new PreviewError('unknown_preview')
    if (info && (!info.isFile() || info.nlink !== 1)) throw new PreviewError('invalid_input')
  }
  return new PreviewJournal(file, mode)
}

function key(runId: string, revision: string) {
  const parsed = PreviewKey.safeParse({ runId, revision: Number(revision) })
  if (!parsed.success || String(parsed.data.revision) !== revision)
    throw new PreviewError('invalid_input')
  return parsed.data
}

export async function previewCli(command: Command, args: string[], application: string) {
  const [a, b, c, d, e, f, g] = args
  try {
    if (command === 'plan-delivery-stop' && args.length === 3 && a && b && c) {
      const records = journal(a, 'deliver')
      try {
        printDelivery(stopDelivery(records, resolve(a), key(b, c)))
      } finally {
        records.close()
      }
      return
    }
    const delivery = deliveryCommand(command, args.length, e, f, g)
    if (delivery && a && b && c && d) {
      const target = key(c, d)
      const local = projects(b, application)
      const records = journal(a, delivery.kind === 'status' ? 'read' : 'deliver', local.root)
      try {
        const record = records.lookup(target)
        if (!record) throw new PreviewError('unknown_preview')
        const { codaDagProfile } = await import('./tests/coda/dag-profile.js')
        const interrupt = new AbortController()
        const stop = () => interrupt.abort()
        process.once('SIGINT', stop)
        process.once('SIGTERM', stop)
        try {
          printDelivery(
            await runDelivery(
              records,
              local,
              resolve(a),
              target,
              codaDagProfile(record.intent.context.case.caseId),
              delivery,
              Date.now,
              interrupt.signal,
            ),
          )
        } finally {
          process.removeListener('SIGINT', stop)
          process.removeListener('SIGTERM', stop)
        }
      } finally {
        records.close()
      }
      return
    }
    if (command === 'plan-run' && args.length === 6 && a && b && c && d && e && f) {
      const target = key(c, d)
      const digest = PreviewDigest.safeParse(e)
      if (!digest.success) throw new PreviewError('invalid_input')
      let tape: ExecutionTapeV1
      try {
        tape = ExecutionTapeV1.parse(jsonFile(f).value)
      } catch {
        throw new PreviewError('invalid_input')
      }
      const local = projects(b, application)
      const records = journal(a, 'execute', local.root)
      try {
        const record = records.lookup(target)
        if (!record) throw new PreviewError('unknown_preview')
        const { codaDagProfile } = await import('./tests/coda/dag-profile.js')
        const profile = codaDagProfile(record.intent.context.case.caseId)
        printExecution(
          await executeDag(records, local, resolve(a), target, digest.data, tape, profile),
        )
      } finally {
        records.close()
      }
      return
    }
    if (
      (command === 'plan-run-status' ||
        command === 'plan-run-stop' ||
        command === 'plan-run-reconcile') &&
      (args.length === 3 || (command === 'plan-run-reconcile' && args.length === 4 && d)) &&
      a &&
      b &&
      c
    ) {
      const target = key(b, c)
      const local = d ? projects(d, application) : undefined
      const records = journal(a, command === 'plan-run-status' ? 'read' : 'confirm', local?.root)
      try {
        const result =
          command === 'plan-run-stop'
            ? stopDag(records, target)
            : command === 'plan-run-reconcile'
              ? await reconcileDag(
                  records,
                  resolve(a),
                  target,
                  local && {
                    projects: local,
                    profile: (await import('./tests/coda/dag-profile.js')).codaDagProfile,
                  },
                )
              : executionResult(target, records.execution(target))
        printExecution(result)
      } finally {
        records.close()
      }
      return
    }
    if (command === 'plan-preview-context' && args.length === 3 && a && b && c) {
      const parameters = input(b, c)
      const { context, contextDigest } = await projects(a, application).context(
        parameters,
        AbortSignal.timeout(parameters.manifest.limits.planningMs),
      )
      console.log(JSON.stringify({ context, contextDigest }))
      return
    }
    let response: PreviewResponseV1
    if (command === 'plan-preview' && args.length === 5 && a && b && c && d && e) {
      const parameters = input(c, d)
      const local = projects(b, application)
      const records = journal(a, 'create', local.root)
      try {
        response = await planPreview(records, local, parameters, () => {
          try {
            return jsonFile(e).value
          } catch {
            throw new PreviewError('invalid_reply')
          }
        })
      } finally {
        records.close()
      }
    } else if (
      (command === 'plan-preview-read' ||
        command === 'plan-preview-status' ||
        command === 'plan-preview-events') &&
      args.length === 3 &&
      a &&
      b &&
      c
    ) {
      const records = journal(a, 'read')
      try {
        if (command === 'plan-preview-events') {
          const after = Number(c)
          if (
            !Number.isSafeInteger(after) ||
            after < 0 ||
            String(after) !== c ||
            !PreviewId.safeParse(b).success
          )
            throw new PreviewError('invalid_input')
          response = records.events(b, after)
        } else response = records.response(key(b, c), command === 'plan-preview-status')
      } finally {
        records.close()
      }
    } else if (command === 'plan-preview-confirm' && args.length === 5 && a && b && c && d && e) {
      const target = key(c, d)
      const digest = PreviewDigest.safeParse(e)
      if (!digest.success) throw new PreviewError('invalid_input')
      const local = projects(b, application)
      const records = journal(a, 'confirm', local.root)
      try {
        const record = records.lookup(target)
        if (!record) throw new PreviewError('unknown_preview')
        if (record.outcome?.kind !== 'proposal') throw new PreviewError('revision_conflict')
        if (record.outcome.planDigest !== digest.data) throw new PreviewError('digest_mismatch')
        await local.current(record.intent, AbortSignal.timeout(5000))
        response = records.confirm(target, digest.data)
      } finally {
        records.close()
      }
    } else throw new PreviewError('invalid_input')
    print(response)
  } catch (error) {
    if (!(error instanceof PreviewError)) throw error
    print({ kind: 'refusal', reason: error.reason, receipt: null })
  }
}

function deliveryCommand(
  command: Command,
  length: number,
  sha?: string,
  value?: string,
  binding?: string,
): DeliveryCommand | undefined {
  if (length === 4 && command === 'plan-delivery-status') return { kind: 'status' }
  if (length === 4 && command === 'plan-delivery-reconcile') return { kind: 'reconcile' }
  if (!CaseV1.shape.baseSha.safeParse(sha).success || sha === undefined) return
  if (length === 5 && command === 'plan-review-context') return { kind: 'context', sha }
  if (length === 6 && command === 'plan-review' && value && PreviewDigest.safeParse(value).success)
    return { kind: 'review', sha, contextDigest: value }
  if (length === 6 && command === 'plan-correct' && value) {
    try {
      return { kind: 'correct', sha, tape: CorrectionTapeV1.parse(jsonFile(value).value) }
    } catch {
      throw new PreviewError('invalid_input')
    }
  }
  if (
    length === 7 &&
    command === 'plan-decide' &&
    (value === 'deliver' || value === 'reject') &&
    binding &&
    PreviewDigest.safeParse(binding).success
  )
    return { kind: 'decide', sha, action: value, evidence: binding }
  return undefined
}

function printDelivery(response: unknown) {
  const validated = DeliveryResponseV1.parse(response)
  console.log(JSON.stringify(validated))
  if (validated.kind === 'result' && ['paused', 'failed', 'stopped'].includes(validated.status))
    process.exitCode = 2
}

function print(response: PreviewResponseV1) {
  console.log(JSON.stringify(PreviewResponseV1.parse(response)))
  if (response.kind === 'refusal') process.exitCode = response.reason === 'journal_busy' ? 75 : 2
}

function printExecution(response: ReturnType<typeof executionResult>) {
  const result = ExecutionResultV1.parse(response)
  console.log(JSON.stringify(result))
  if (result.status === 'failed' || result.status === 'paused') process.exitCode = 2
}
