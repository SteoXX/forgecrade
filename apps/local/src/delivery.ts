import { randomUUID } from 'node:crypto'
import { closeSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
import {
  AttemptV1,
  CheckV1,
  DecisionV1,
  ReviewContextV1,
  DeliveryResponseV1,
  ReviewProbeReceiptV1,
  ReviewV1,
  type CorrectionTapeV1,
  type DecisionIntentV1,
  type DeliveryEvent,
  type DeliveryReason,
  type PreviewKey,
  type ReviewProbeV1,
} from '@forgecrade/contracts'
import {
  deliveryRef,
  evidenceDigest,
  PreviewError,
  previewDigest,
  previewJson,
  validateDelivery,
} from '@forgecrade/domain'
import { tryAcquireDirectory, tryAcquireHostQa } from '@forgecrade/runtime'
import type { PreviewJournal } from '@forgecrade/store'
import { workspace, type DagProfile } from './dag.js'
import { DagGit } from './dag-git.js'
import { DeliveryGit, PublishInterrupted } from './delivery-git.js'
import type { PreviewProjects } from './preview.js'
import { reviewOutputDigest, reviewProbeDigest, runReviewProbe } from './tests/coda/review-probe.js'
import { codaReviewer } from './tests/coda/reviewer.js'

class DeliveryHalt extends Error {
  constructor(readonly reason: DeliveryReason) {
    super(reason)
  }
}
function requireEvidence(ok: unknown): asserts ok {
  if (!ok) throw new DeliveryHalt('unknown_result')
}

type ReviewContext = ReturnType<typeof reviewContext>
type Snapshot = ReadonlyMap<string, Buffer>
type Clock = () => number
type Records = Pick<
  PreviewJournal,
  'lookup' | 'execution' | 'delivery' | 'deliveryChange' | 'deliveryCanCorrect'
>

function reviewContext(
  criteria: { id: string; text: string }[],
  sha: string,
  diff: string,
  checks: CheckV1[],
) {
  return ReviewContextV1.parse({
    version: 1,
    role: 'reviewer',
    candidateSha: sha,
    criteria,
    diff,
    checks,
  })
}
const digest = (value: unknown) => previewDigest(previewJson(value))

export type DeliveryCommand =
  | { kind: 'context'; sha: string }
  | { kind: 'review'; sha: string; contextDigest: string }
  | { kind: 'correct'; sha: string; tape: CorrectionTapeV1 }
  | { kind: 'decide'; sha: string; action: DecisionIntentV1['action']; evidence: string }
  | { kind: 'status' | 'reconcile' }

function summarizeStop(key: PreviewKey, events: DeliveryEvent[]) {
  const end = events.at(-1)
  return DeliveryResponseV1.parse({
    kind: 'delivery_stop',
    version: 1,
    ...key,
    status:
      end?.kind === 'stop_confirmed' ? 'stopped' : end?.kind === 'halt' ? 'paused' : 'stopping',
    reason: end?.kind === 'stop_confirmed' ? 'stopped' : end?.kind === 'halt' ? end.reason : null,
    stopMs: end?.kind === 'stop_confirmed' ? end.durationMs : null,
    events: events.map((event, index) => ({ ...event, sequence: index + 1 })),
  })
}

function observeStop(records: Records, key: PreviewKey, clock: Clock, ownerDrained: boolean) {
  return records.deliveryChange(key, (history) => {
    const stop = history.find(({ kind }) => kind === 'stop_request')
    if (!stop || history.at(-1)?.kind !== 'stop_request') return undefined
    const at = clock()
    const prior = history.at(-2)
    if (!ownerDrained && prior?.kind === 'correction_intent')
      return { kind: 'halt', reason: 'unknown_result', at }
    if (
      !ownerDrained &&
      (prior?.kind === 'check_intent' || prior?.kind === 'review_check_intent')
    ) {
      // The Coda sandbox inherits the QA lock. A lost coordinator therefore
      // does not prove that the check has stopped.
      const qa = tryAcquireHostQa()
      if (qa === null) return undefined
      closeSync(qa)
    }
    return { kind: 'stop_confirmed', at, durationMs: at - stop.at }
  })
}

export function stopDelivery(
  records: Records,
  state: string,
  key: PreviewKey,
  clock: Clock = Date.now,
) {
  const events = records.deliveryChange(key, (history) => {
    if (history.some(({ kind }) => kind === 'decision')) throw new PreviewError('decision_consumed')
    if (!history.some(({ kind }) => kind === 'halt' || kind === 'stop_request'))
      return { kind: 'stop_request', at: clock() }
    return undefined
  })
  const fd = tryAcquireDirectory(state)
  if (fd === null) return summarizeStop(key, events)
  try {
    return summarizeStop(key, observeStop(records, key, clock, false))
  } finally {
    closeSync(fd)
  }
}

export async function runDelivery(
  records: Records,
  projects: PreviewProjects,
  state: string,
  key: PreviewKey,
  profile: DagProfile,
  command: DeliveryCommand,
  clock: Clock = Date.now,
  interrupt?: AbortSignal,
) {
  const fd = tryAcquireDirectory(state)
  if (fd === null) throw new PreviewError('execution_busy')
  try {
    const record = records.lookup(key)
    if (record?.outcome?.kind !== 'proposal' || !record.confirmation)
      throw new PreviewError('preview_unconfirmed')
    const {
      intent,
      outcome: { plan, planDigest },
    } = record
    const execution = records.execution(key)
    const finish = execution.at(-1)
    if (finish?.kind !== 'finish' || finish.reason !== 'completed')
      throw new PreviewError('delivery_unavailable')
    profile.validate(intent)
    const uid = process.getuid?.()
    const history = () => records.delivery(key)
    const fold = (events: DeliveryEvent[]) => validateDelivery(events, execution, plan, intent)
    const initial = fold(history())
    const { grant } = initial
    if (
      grant.expiresAt !==
        Math.min(grant.at + plan.limits.executionMs, record.confirmation.at + 900_000) ||
      grant.at < record.confirmation.at ||
      uid === undefined ||
      grant.operatorDigest !== digest({ uid, scope: projects.scope }) ||
      previewJson(grant.aggregateChecks) !== previewJson(profile.aggregateChecks)
    )
      throw new PreviewError('incompatible_replay')

    const reviewer = codaReviewer()
    const root = workspace(state, key)
    const abort = new AbortController()
    const signal = AbortSignal.any([
      abort.signal,
      AbortSignal.timeout(120_000),
      ...(interrupt ? [interrupt] : []),
    ])
    const stopIfHalted = () => {
      const current = fold(history())
      if (current.halt) throw new DeliveryHalt(current.halt.reason)
      if (current.stopRequestedAt !== undefined) throw new DeliveryHalt('stopped')
      if (clock() >= grant.expiresAt) throw new DeliveryHalt('deadline')
    }
    const guard = async () => {
      stopIfHalted()
      signal.throwIfAborted()
      records.delivery(key, planDigest)
      await projects.current(intent, signal)
      stopIfHalted()
    }
    const git = new DagGit(root, plan.case.baseSha, signal, guard)
    let evidenceGit = new DeliveryGit(root, git, signal)

    const append = (event: OmitTime, active = true) =>
      records.deliveryChange(
        key,
        (events) => {
          const at = clock()
          const current = fold(events)
          if (current.halt) throw new DeliveryHalt(current.halt.reason)
          if (current.stopRequestedAt !== undefined) throw new DeliveryHalt('stopped')
          if (active && at >= grant.expiresAt) throw new DeliveryHalt('deadline')
          return { ...event, at }
        },
        active ? planDigest : undefined,
      )
    const budgetExhausted = (s: ReturnType<typeof fold>) =>
      !s.pending &&
      s.review?.verdict === 'veto' &&
      (s.fixes >= plan.limits.maxCorrections || !records.deliveryCanCorrect(key))
    const result = (override?: DeliveryReason) => {
      const events = history()
      const s = fold(events)

      const reason = override ?? s.halt?.reason ?? (budgetExhausted(s) ? 'budget' : null)
      return {
        version: 1,
        kind: 'result' as const,
        ...key,
        planDigest,
        status: reason
          ? reason === 'check_failed' || reason === 'peer_mismatch'
            ? 'failed'
            : reason === 'stopped'
              ? 'stopped'
              : 'paused'
          : s.stopRequestedAt !== undefined
            ? 'stopping'
            : (s.decision?.outcome ??
              (s.pending
                ? 'pending'
                : s.review?.verdict === 'veto'
                  ? 'vetoed'
                  : s.review
                    ? 'awaiting_decision'
                    : s.candidate.remaining.length
                      ? 'awaiting_qa'
                      : 'awaiting_review')),
        reason,
        stopMs: s.stopMs ?? null,
        candidateSha: s.candidate.sha,
        review: s.review ?? null,
        evidenceDigest: s.review ? evidenceDigest(s.candidate, s.review) : null,
        decision: s.decision
          ? DecisionV1.parse(override ? { ...s.decision, outcome: 'suspended' } : s.decision)
          : null,
        corrections: s.fixes,
        reviews: s.reviews,
        events: events.map((event, index) => ({ ...event, sequence: index + 1 })),
      }
    }

    async function snapshot(sha: string, checks: CheckV1[] = []) {
      try {
        return await profile.verifyQa(git.repo, sha, checks, signal, true)
      } catch {
        throw new DeliveryHalt('unknown_result')
      }
    }

    function verifyProposal(proposal: ReviewProbeV1, files: Snapshot) {
      const line = files.get(proposal.path)?.toString('utf8').split('\n')[proposal.line - 1]
      if (
        line === undefined ||
        previewDigest(line) !== proposal.lineDigest ||
        !line.includes("job.id !== '" + proposal.inputId + "'")
      )
        throw new DeliveryHalt('peer_mismatch')
    }

    async function checkReviewProposal(
      attemptId: string,
      proposal: ReviewProbeV1,
      candidateSha: string,
    ) {
      const binding = {
        attemptId,
        candidateSha,
        inputId: proposal.inputId,
        proposalDigest: digest(proposal),
        suiteDigest: reviewProbeDigest(proposal.inputId),
      }
      stopIfHalted()
      const deadline = AbortSignal.any([
        signal,
        AbortSignal.timeout(Math.max(1, Math.min(5_000, grant.expiresAt - clock()))),
      ])
      let qaFd: number | null = null
      try {
        while (qaFd === null) {
          deadline.throwIfAborted()
          qaFd = tryAcquireHostQa(deadline)
          if (qaFd === null) await delay(50, undefined, { signal: deadline })
        }
        await guard()
        append({ kind: 'review_check_intent', ...binding })
        const check = ReviewProbeReceiptV1.parse(
          await runReviewProbe(
            git.repo,
            binding,
            deadline,
            async () => {
              await git.verify({ attemptId: initial.candidate.attemptId, sha: candidateSha })
              await guard()
            },
            qaFd,
          ),
        )
        stopIfHalted()
        append({ kind: 'review_check_receipt', check })
        if (check.status === 'timeout' || check.status === 'error')
          throw new DeliveryHalt('unknown_result')
        return check
      } finally {
        if (qaFd !== null) closeSync(qaFd)
      }
    }

    function receipts(
      events: readonly (DeliveryEvent | (typeof execution)[number])[],
      attemptId: string,
    ) {
      return events.flatMap((event) =>
        event.kind === 'check_receipt' && event.attemptId === attemptId ? [event.check] : [],
      )
    }

    const contextBinding = (context: ReviewContext, attemptId: string) =>
      digest({ key, planDigest, owner: grant.owner, attemptId, context })

    async function verify(events: DeliveryEvent[]) {
      const s = fold(events)
      records.delivery(key, planDigest)
      const source = await projects.current(intent, signal)
      requireEvidence(source !== git.repo)
      await profile.verifyQa(source, plan.case.baseSha, [], signal)
      evidenceGit = new DeliveryGit(root, git, signal)
      // Read authenticated objects before using any metadata or worktree content
      // from the private repository for Git commands.
      await evidenceGit.checkout(await snapshot(plan.case.baseSha), plan.case.baseSha)
      const initialQa = execution.find(
        (event) => event.kind === 'commit' && event.attemptId === initialCandidate.attemptId,
      )
      const aggregate = execution.find(
        (event) => event.kind === 'reserve' && event.attemptId === initialCandidate.attemptId,
      )
      requireEvidence(initialQa?.kind === 'commit' && aggregate?.kind === 'reserve')
      const reviewChecks = new Map<
        string,
        { files: Snapshot; context: ReviewContext; contextDigest: string }
      >()
      const verifyCandidate = async (attemptId: string, sha: string, input?: string) => {
        await evidenceGit.verify({ attemptId, sha })
        const checks = receipts([...execution, ...events], attemptId)
        const files = await snapshot(
          sha,
          checks.filter(({ status }) => status === 'pass' || status === 'fail'),
        )
        const diff = await evidenceGit.patch(plan.case.baseSha, sha)
        if (input) {
          await evidenceGit.parent(sha, input)
          await evidenceGit.checkout(files, input, attemptId)
        }
        const context = reviewContext(intent.context.criteria, sha, diff, checks)
        reviewChecks.set(sha, { files, context, contextDigest: contextBinding(context, attemptId) })
      }
      for (const event of execution) {
        if (event.kind !== 'dispatch') continue
        const { attemptId, inputSha, parentShas, nodeId, contextDigest } = event.attempt
        const node = plan.nodes.find(({ id }) => id === nodeId)
        requireEvidence(node)
        const commit = execution.find(
          (entry) => entry.kind === 'commit' && entry.attemptId === attemptId,
        )
        requireEvidence(commit?.kind === 'commit')
        await evidenceGit.verify({ attemptId, sha: commit.sha })
        const files = await snapshot(commit.sha, receipts(execution, attemptId))
        await evidenceGit.parent(commit.sha, inputSha)
        await evidenceGit.input(inputSha, parentShas, plan.case.baseSha)
        const inputFiles = await Promise.all(
          [...new Set([...node.reads, ...node.writes])].map(async (path) => ({
            path,
            digest: previewDigest(await git.read(inputSha, path)),
          })),
        )
        requireEvidence(
          contextDigest ===
            digest({
              key,
              attemptId,
              node,
              inputSha,
              parentShas,
              files: inputFiles,
              planDigest,
              peerDigest: grant.peerDigest,
            }),
        )
        await evidenceGit.checkout(files, inputSha, attemptId)
        requireEvidence(
          previewJson(await git.diff(inputSha, commit.sha)) === previewJson(commit.paths),
        )
      }
      await verifyCandidate(initialQa.attemptId, initialQa.sha)
      await evidenceGit.input(initialQa.sha, aggregate.parentShas, plan.case.baseSha)
      requireEvidence(
        previewJson(await git.diff(plan.case.baseSha, initialQa.sha)) ===
          previewJson(initialQa.paths),
      )
      let inReview: Extract<DeliveryEvent, { kind: 'review_intent' }> | undefined
      let input = initialQa.sha
      for (const event of events) {
        if (event.kind === 'review_intent') {
          const proof = reviewChecks.get(input)
          requireEvidence(
            proof &&
              proof.contextDigest === event.contextDigest &&
              event.reviewerDigest === reviewer.digest &&
              previewDigest(proof.context.diff) === event.diffDigest,
          )
          inReview = event
        } else if (event.kind === 'review_check_intent') {
          requireEvidence(event.suiteDigest === reviewProbeDigest(event.inputId))
        } else if (event.kind === 'review_check_receipt') {
          const { check } = event
          if (check.status === 'pass' || check.status === 'fail')
            requireEvidence(check.outputDigest === reviewOutputDigest(check.inputId, check.status))
        } else if (event.kind === 'review') {
          const proof = reviewChecks.get(input)
          requireEvidence(inReview && proof && event.review.contextDigest === proof.contextDigest)
          for (const proposal of event.review.proposals) verifyProposal(proposal, proof.files)
        } else if (event.kind === 'corrected') {
          await verifyCandidate(event.attemptId, event.sha, input)
          requireEvidence(
            previewJson(await git.diff(input, event.sha)) === previewJson(event.paths),
          )
          input = event.sha
        }
      }
      const proof = reviewChecks.get(s.candidate.sha)
      requireEvidence(proof)
      const observed = await evidenceGit.ref(
        plan.case.baseSha,
        deliveryRef(key),
        s.dispatched ? s.decision : undefined,
      )
      if (s.decision?.outcome === 'delivered') requireEvidence(observed)
      return { ...proof, source, observed }
    }

    async function checkCandidate() {
      const s = fold(history())
      for (const checkId of s.candidate.remaining) {
        const { attemptId, sha } = s.candidate
        const remaining = grant.expiresAt - clock()
        stopIfHalted()
        const timeout = Math.min(remaining, profile.timeout(checkId))
        const deadline = AbortSignal.any([signal, AbortSignal.timeout(timeout)])
        let qaFd: number | null = null
        try {
          while (qaFd === null) {
            deadline.throwIfAborted()
            qaFd = tryAcquireHostQa(deadline)
            if (qaFd === null) await delay(50, undefined, { signal: deadline })
          }
          await guard()
          append({ kind: 'check_intent', attemptId, checkId, sha })
          const check = CheckV1.parse(
            await profile.check(
              git,
              sha,
              checkId,
              deadline,
              async () => {
                await git.verify({ attemptId, sha })
                await guard()
              },
              qaFd,
            ),
          )
          stopIfHalted()
          append({ kind: 'check_receipt', attemptId, check })
          if (check.status !== 'pass')
            throw new DeliveryHalt(check.status === 'fail' ? 'check_failed' : 'unknown_result')
        } finally {
          if (qaFd !== null) closeSync(qaFd)
        }
      }
    }

    const initialCandidate = fold([]).candidate
    // The effect owner drains its children before confirming a requested stop.
    const poll = setInterval(() => {
      try {
        const current = fold(history())
        if (!current.halt && current.stopRequestedAt !== undefined)
          abort.abort(new DeliveryHalt('stopped'))
      } catch (error) {
        abort.abort(error)
      }
    }, 75)
    try {
      if (initial.stopRequestedAt !== undefined && !initial.halt) {
        if (command.kind !== 'status') observeStop(records, key, clock, false)
        return result()
      }
      if ('sha' in command && command.sha !== initial.candidate.sha)
        throw new PreviewError('digest_mismatch')
      if (
        initial.decision &&
        command.kind === 'decide' &&
        (command.action !== initial.decision.action ||
          command.evidence !== initial.decision.evidenceDigest)
      )
        throw new PreviewError('decision_consumed')
      const proof = await verify(history())
      if (initial.halt || budgetExhausted(initial)) return result()
      if (initial.decision) {
        if (command.kind !== 'decide' && command.kind !== 'reconcile' && command.kind !== 'status')
          throw new PreviewError('decision_consumed')
        if (initial.decision.outcome === 'pending') {
          if (command.kind === 'status') return result()
          if (proof.observed)
            append({ kind: 'delivered', decisionId: initial.decision.decisionId }, false)
          else
            throw new DeliveryHalt(
              initial.dispatched
                ? 'unknown_result'
                : clock() >= grant.expiresAt
                  ? 'deadline'
                  : 'not_dispatched',
            )
        }
        return result()
      }
      if (initial.pending) {
        if (command.kind === 'status') return result()
        throw new DeliveryHalt('unknown_result')
      }
      if (initial.candidate.checks.some(({ status }) => status !== 'pass')) {
        const failed = initial.candidate.checks.at(-1)?.status
        throw new DeliveryHalt(failed === 'fail' ? 'check_failed' : 'unknown_result')
      }
      stopIfHalted()
      switch (command.kind) {
        case 'status':
        case 'reconcile':
          return result()
        case 'context': {
          if (initial.review) return result()
          await checkCandidate()
          const { context, contextDigest } = await verify(history())
          stopIfHalted()
          return {
            version: 1,
            kind: 'review_context' as const,
            context,
            contextDigest,
          }
        }
        case 'review': {
          if (command.contextDigest !== proof.contextDigest)
            throw new DeliveryHalt('review_conflict')
          if (initial.review) return result()
          if (initial.candidate.remaining.length) throw new PreviewError('delivery_unavailable')
          const attemptId = randomUUID()
          const { context, contextDigest } = proof
          await guard()
          append({
            kind: 'review_intent',
            attemptId,
            candidateSha: command.sha,
            contextDigest,
            diffDigest: previewDigest(context.diff),
            reviewerDigest: reviewer.digest,
          })
          await guard()
          const deadline = AbortSignal.any([
            signal,
            AbortSignal.timeout(Math.max(1, Math.min(5_000, grant.expiresAt - clock()))),
          ])
          const response = await reviewer.run(
            { version: 1, attemptId, context, contextDigest },
            deadline,
            fd,
          )
          stopIfHalted()
          if (!response) throw new DeliveryHalt('unknown_result')
          if (!response.reply.success) throw new DeliveryHalt('peer_mismatch')
          const reply = response.reply.data
          const allowed = new Set(plan.nodes.flatMap(({ writes }) => writes))
          if (
            reply.attemptId !== attemptId ||
            reply.candidateSha !== command.sha ||
            reply.contextDigest !== contextDigest ||
            previewJson(reply.criteria) !== previewJson(initial.criteria) ||
            reply.proposals.some(
              ({ path, criterion }) => !allowed.has(path) || !reply.criteria.includes(criterion),
            )
          )
            throw new DeliveryHalt('peer_mismatch')
          for (const proposal of reply.proposals) verifyProposal(proposal, proof.files)
          const findings: ReviewV1['findings'] = []
          for (const proposal of reply.proposals) {
            const check = await checkReviewProposal(attemptId, proposal, command.sha)
            if (check.status === 'fail') findings.push({ ...proposal, failedCheck: check })
          }
          const review = ReviewV1.parse({
            ...reply,
            ...key,
            verdict: findings.length ? 'veto' : 'approve',
            findings,
            reviewer: 'offline-coda-review-v1',
            reviewerDigest: reviewer.digest,
            replyDigest: digest(reply),
            durationMs: response.durationMs,
          })
          await verify(history())
          await guard()
          append({ kind: 'review', review })
          return result()
        }
        case 'correct': {
          const { review } = initial
          if (review?.verdict !== 'veto' || command.tape.reviewAttemptId !== review.attemptId)
            throw new PreviewError('delivery_unavailable')
          if (initial.fixes >= plan.limits.maxCorrections) throw new DeliveryHalt('budget')
          const { edits } = command.tape
          const paths = [...new Set(review.findings.map(({ path }) => path))].sort()
          if (
            previewJson(edits.map(({ path }) => path).sort()) !== previewJson(paths) ||
            edits.some(({ path, before, text }) => {
              const old = proof.files.get(path)
              return !old || previewDigest(old) !== before || old.equals(Buffer.from(text))
            })
          )
            throw new PreviewError('file_scope')
          const attempt = AttemptV1.parse({
            version: 1,
            ...key,
            attemptId: randomUUID(),
            runtime: 'offline-file-v1',
            status: 'dispatched',
            nodeId: 'correction',
            inputSha: command.sha,
            parentShas: [command.sha],
            contextDigest: digest(review),
          })
          await guard()
          append({
            kind: 'correction_intent',
            attempt,
            reviewAttemptId: review.attemptId,
            replyDigest: digest(command.tape),
          })
          const checkout = await git.checkout(attempt)
          const { sha, paths: actual } = await git.write(attempt, checkout, edits)
          await guard()
          append({ kind: 'corrected', attemptId: attempt.attemptId, sha, paths: actual })
          await verify(history())
          return result()
        }
        case 'decide': {
          const { review, candidate } = initial
          if (review?.verdict !== 'approve') throw new PreviewError('delivery_unavailable')
          if (command.evidence !== evidenceDigest(candidate, review))
            throw new PreviewError('digest_mismatch')
          const decision: DecisionIntentV1 = {
            version: 1,
            ...key,
            decisionId: randomUUID(),
            operatorDigest: grant.operatorDigest,
            project: intent.project,
            attemptId: candidate.attemptId,
            reviewAttemptId: review.attemptId,
            candidateSha: command.sha,
            baseSha: plan.case.baseSha,
            planDigest,
            diffDigest: previewDigest(proof.context.diff),
            evidenceDigest: command.evidence,
            action: command.action,
            risk: 'local',
            destination: deliveryRef(key),
            expiresAt: grant.expiresAt,
          }
          await guard()
          append({ kind: 'decision', intent: decision })
          if (decision.action === 'reject') return result()
          const refreshed = await verify(history())
          const stamps = evidenceGit.stamp(refreshed.source, intent.branch, decision.baseSha)
          await verify(history())
          await guard()
          append({ kind: 'dispatch', decisionId: decision.decisionId })
          const exit = await evidenceGit.publish(decision, stamps, fd)
          if (
            exit === 2 &&
            !(await evidenceGit.ref(decision.baseSha, decision.destination, decision))
          )
            throw new DeliveryHalt(clock() >= grant.expiresAt ? 'deadline' : 'workspace')
          requireEvidence((await verify(history())).observed)
          append({ kind: 'delivered', decisionId: decision.decisionId }, false)
          return result()
        }
      }
    } catch (error) {
      if (
        error instanceof PreviewError &&
        [
          'digest_mismatch',
          'delivery_unavailable',
          'decision_consumed',
          'file_scope',
          'journal_busy',
          'incompatible_replay',
        ].includes(error.reason)
      )
        throw error
      const reason =
        error instanceof DeliveryHalt
          ? error.reason
          : error instanceof PreviewError &&
              (error.reason === 'base_drift' ||
                error.reason === 'revision_conflict' ||
                error.reason === 'budget')
            ? error.reason
            : 'unknown_result'
      const s = fold(history())
      if (s.stopRequestedAt !== undefined && !s.halt) {
        if (command.kind !== 'status') observeStop(records, key, clock, !initial.pending)
        return result()
      }
      // An interrupted publisher may have committed. Keep its decision open
      // for a fresh process with a live signal to inspect the actual ref.
      if (
        s.dispatched &&
        s.decision?.outcome === 'pending' &&
        (signal.aborted || error instanceof PublishInterrupted)
      )
        return result('unknown_result')
      if (
        s.halt ||
        s.decision?.outcome === 'delivered' ||
        s.decision?.outcome === 'rejected' ||
        command.kind === 'status'
      )
        return result(reason)
      append({ kind: 'halt', reason: reason === 'stopped' ? 'unknown_result' : reason }, false)
      return result()
    } finally {
      clearInterval(poll)
    }
  } finally {
    closeSync(fd)
  }
}

type OmitTime = DeliveryEvent extends infer E
  ? E extends DeliveryEvent
    ? Omit<E, 'at'>
    : never
  : never
