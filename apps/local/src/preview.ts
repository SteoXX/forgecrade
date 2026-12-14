import { createHash } from 'node:crypto'
import { addAbortListener } from 'node:events'
import {
  PreviewContextV1,
  PreviewPeerV1,
  previewProvenanceV1,
  type PreviewBriefV1,
  type PreviewIntentV1,
  type PreviewManifestV1,
  type PreviewOutcomeV1,
} from '@forgecrade/contracts'
import {
  PreviewError,
  previewDigest,
  previewJson,
  previewPlan,
  previewPolicyDigest,
} from '@forgecrade/domain'
import { LocalProjects } from '@forgecrade/runtime'
import type { PreviewJournal } from '@forgecrade/store'

type Input = {
  brief: PreviewBriefV1
  manifest: PreviewManifestV1
  briefDigest: string
  suiteDigest: string
}
export type PreviewPeer = (
  request: { context: PreviewContextV1; contextDigest: string },
  signal: AbortSignal,
) => unknown

export class PreviewProjects extends LocalProjects {
  async current(
    { project, branch, rootScope, repositoryIdentity, context }: PreviewIntentV1,
    signal: AbortSignal,
  ) {
    if (rootScope !== this.scope) throw new PreviewError('repository_unavailable')
    const { repo } = await this.inspect(project, signal, repositoryIdentity).catch(() => {
      throw new PreviewError('repository_unavailable')
    })
    await this.verifyRef(repo, branch, context.case.baseSha, signal)
    return repo
  }

  private async verifyRef(repo: string, branch: string, baseSha: string, signal: AbortSignal) {
    if ((await this.git(repo, signal, ['remote'])).length)
      throw new PreviewError('repository_unavailable')
    const head = await this.git(repo, signal, [
      'show-ref',
      '--verify',
      '--hash',
      'refs/heads/' + branch,
    ]).catch(() => {
      throw new PreviewError('base_drift')
    })
    if (head.toString() !== baseSha + '\n') throw new PreviewError('base_drift')
  }

  async context({ brief, manifest, briefDigest, suiteDigest }: Input, signal: AbortSignal) {
    if (brief.caseId !== manifest.caseId) throw new PreviewError('invalid_input')
    if (manifest.checks.some(({ timeoutMs }) => timeoutMs > manifest.limits.executionMs))
      throw new PreviewError('budget')
    try {
      const { repo, identity } = await this.inspect(brief.project, signal)
      await this.verifyRef(repo, brief.branch, brief.baseSha, signal)
      const tree = await this.git(repo, signal, [
        '--literal-pathspecs',
        'ls-tree',
        '-rz',
        brief.baseSha + '^{commit}',
        '--',
        ...manifest.files.map(({ path }) => path),
      ])
      const blobs = new Map<string, string>()
      for (const entry of tree.toString().split('\0').slice(0, -1)) {
        const match = /^100(?:644|755) blob ([a-f0-9]{40})\t([^\n]+)$/.exec(entry)
        const [, id, path] = match ?? []
        if (!id || !path || blobs.has(path)) throw new PreviewError('file_scope')
        blobs.set(path, id)
      }
      const files: PreviewContextV1['files'] = []
      if (blobs.size !== manifest.files.length) throw new PreviewError('file_scope')
      for (const file of manifest.files) {
        const id = blobs.get(file.path)
        if (!id) throw new PreviewError('file_scope')
        const bytes = await this.git(repo, signal, ['cat-file', 'blob', id])
        if (
          createHash('sha1')
            .update('blob ' + bytes.length + '\0')
            .update(bytes)
            .digest('hex') !== id ||
          !Buffer.from(bytes.toString('utf8')).equals(bytes) ||
          bytes.includes(0)
        )
          throw new PreviewError('file_scope')
        files.push({ ...file, digest: previewDigest(bytes) })
      }
      const context = PreviewContextV1.parse({
        version: 1,
        role: 'planner',
        profile: manifest.profile,
        provenance: previewProvenanceV1,
        case: {
          version: 1,
          caseId: brief.caseId,
          baseSha: brief.baseSha,
          briefDigest,
          suiteDigest,
          environmentDigest: manifest.environmentDigest,
        },
        runId: brief.runId,
        revision: brief.revision,
        policyDigest: previewPolicyDigest(manifest, previewProvenanceV1),
        limits: manifest.limits,
        objective: brief.objective,
        constraints: brief.constraints,
        criteria: brief.criteria,
        files,
        checks: manifest.checks.map(({ id, timeoutMs }) => ({ id, timeoutMs })),
      })
      const intent: PreviewIntentV1 = {
        version: 1,
        context,
        contextDigest: previewDigest(previewJson(context)),
        manifest,
        project: brief.project,
        branch: brief.branch,
        rootScope: this.scope,
        repositoryIdentity: identity,
      }
      await this.current(intent, signal)
      return intent
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError(signal.aborted ? 'planning_timeout' : 'repository_unavailable')
    }
  }
}

type PreviewRecords = Pick<PreviewJournal, 'reserve' | 'response' | 'finish'>
type PreviewRepository = Pick<PreviewProjects, 'context' | 'current'>
type PreviewTime = {
  now: () => number
  deadline: (ms: number) => { signal: AbortSignal; cancel: () => void }
}

const systemPreviewTime: PreviewTime = {
  now: () => performance.now(),
  deadline(ms) {
    const deadline = new AbortController()
    const timer = setTimeout(() => deadline.abort(), ms)
    return { signal: deadline.signal, cancel: () => clearTimeout(timer) }
  },
}

export async function planPreview(
  journal: PreviewRecords,
  projects: PreviewRepository,
  input: Input,
  peer: PreviewPeer,
  time: PreviewTime = systemPreviewTime,
) {
  const deadline = time.deadline(input.manifest.limits.planningMs)
  try {
    return await recordPreview(journal, projects, input, peer, deadline.signal, time.now)
  } finally {
    deadline.cancel()
  }
}

async function recordPreview(
  journal: PreviewRecords,
  projects: PreviewRepository,
  input: Input,
  peer: PreviewPeer,
  signal: AbortSignal,
  now: () => number,
) {
  const started = now()
  const intent = await projects.context(input, signal)
  const key = { runId: intent.context.runId, revision: intent.context.revision }
  if (!journal.reserve(intent)) return journal.response(key)

  let outcome: PreviewOutcomeV1
  try {
    const { context, contextDigest } = intent
    const reply = PreviewPeerV1.safeParse(
      await receivePeer(peer, { context, contextDigest }, signal),
    )
    if (signal.aborted || now() - started >= input.manifest.limits.planningMs)
      throw new PreviewError('planning_timeout')
    if (!reply.success) throw new PreviewError('invalid_reply')
    const answer = reply.data
    if (answer.contextDigest !== contextDigest) throw new PreviewError('context_mismatch')
    switch (answer.kind) {
      case 'proposal':
        outcome = previewPlan(answer.plan, context)
        if (now() - started >= answer.plan.limits.planningMs) throw new PreviewError('budget')
        break
      case 'question':
        outcome = { kind: 'question', question: answer.question }
        break
      case 'refusal':
        outcome = { kind: 'refusal', reason: answer.reason }
        break
    }
    await projects.current(intent, signal)
  } catch (error) {
    outcome = {
      kind: 'refusal',
      reason: signal.aborted
        ? 'planning_timeout'
        : error instanceof PreviewError
          ? error.reason
          : 'peer_unavailable',
    }
  }
  return journal.finish(key, outcome)
}

async function receivePeer(
  peer: PreviewPeer,
  request: Parameters<PreviewPeer>[0],
  signal: AbortSignal,
) {
  if (signal.aborted) throw new PreviewError('planning_timeout')
  let subscription: ReturnType<typeof addAbortListener> | undefined
  try {
    const abort = new Promise<never>((_, reject) => {
      subscription = addAbortListener(signal, () => reject(new PreviewError('planning_timeout')))
    })
    return await Promise.race([Promise.resolve().then(() => peer(request, signal)), abort])
  } finally {
    subscription?.[Symbol.dispose]()
  }
}
