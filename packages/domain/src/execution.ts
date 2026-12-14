import type { AttemptV1, ExecutionEvent, PlanV1 } from '@forgecrade/contracts'
import { previewDigest, previewJson } from './preview.js'

type Reserve = Extract<ExecutionEvent, { kind: 'reserve' }>
type Commit = Extract<ExecutionEvent, { kind: 'commit' }>
type CheckIntent = Extract<ExecutionEvent, { kind: 'check_intent' }>
type Attempt = {
  reservation: Reserve
  dispatch?: AttemptV1
  received?: true
  commit?: Commit
  pending?: CheckIntent
  checks: string[]
  checksPassed: boolean
  settled?: boolean
  failed?: true
}

export function validateExecution(events: ExecutionEvent[], plan: PlanV1) {
  function require(condition: unknown): asserts condition {
    if (!condition) throw new Error('Invalid execution history')
  }
  const grant = events[0]
  require(grant?.kind === 'authorize' && grant.planDigest === previewDigest(previewJson(plan)))
  require(grant.expiresAt > grant.at && grant.expiresAt - grant.at <= plan.limits.executionMs)

  const attempts = new Map<string, Attempt>()
  const outputs = new Map<string, string>()
  const nodes = new Map(plan.nodes.map((node) => [node.id, node]))
  const reservedNodes = new Set<string>()
  const leaves = new Set(plan.nodes.flatMap(({ needs }) => needs))
  let stopped = false
  let finished = false
  let uncertain = false
  let setup: Attempt | undefined
  let aggregate: Attempt | undefined
  let openAuthors = 0

  for (const event of events.slice(1)) {
    require(!finished)
    switch (event.kind) {
      case 'authorize':
        throw new Error('Duplicate execution authority')
      case 'reserve': {
        require(!stopped && !attempts.has(event.attemptId))
        const fresh: Attempt = { reservation: event, checks: [], checksPassed: true }
        attempts.set(event.attemptId, fresh)
        if (event.role === 'setup') {
          require(!setup && attempts.size === 1 && event.parentShas.length === 0)
          setup = fresh
        } else if (event.role === 'author') {
          require(setup?.commit && !aggregate && !reservedNodes.has(event.nodeId))
          const node = nodes.get(event.nodeId)
          require(node)
          require(node.needs.every((id) => outputs.has(id)))
          require(
            previewJson(event.parentShas) === previewJson(node.needs.map((id) => outputs.get(id))),
          )
          reservedNodes.add(event.nodeId)
          require(++openAuthors <= plan.limits.maxAuthors)
        } else {
          require(!aggregate && outputs.size === plan.nodes.length)
          const shas = plan.nodes
            .filter(({ id }) => !leaves.has(id))
            .map(({ id }) => outputs.get(id))
          require(previewJson(event.parentShas) === previewJson(shas))
          aggregate = fresh
        }
        break
      }
      case 'dispatch': {
        const { attempt } = event
        const work = attempts.get(attempt.attemptId)
        require(
          !stopped &&
            work?.reservation.role === 'author' &&
            !work.dispatch &&
            !work.failed &&
            work.reservation.nodeId === attempt.nodeId &&
            attempt.runId === plan.runId &&
            attempt.revision === plan.revision &&
            previewJson(work.reservation.parentShas) === previewJson(attempt.parentShas),
        )
        const nearest = attempt.parentShas[0]
        if (attempt.parentShas.length <= 1)
          require(attempt.inputSha === (nearest ?? plan.case.baseSha))
        work.dispatch = attempt
        break
      }
      case 'peer_receipt': {
        const work = attempts.get(event.attemptId)
        const dispatch = work?.dispatch
        require(
          !stopped &&
            work &&
            dispatch &&
            !work.received &&
            !work.failed &&
            dispatch.contextDigest === event.contextDigest &&
            dispatch.inputSha === event.inputSha &&
            previewJson(dispatch.parentShas) === previewJson(event.parentShas),
        )
        work.received = true
        break
      }
      case 'commit': {
        const work = attempts.get(event.attemptId)
        require(work && !work.commit && !work.failed)
        const { role, nodeId } = work.reservation
        const paths =
          role === 'author' ? nodes.get(nodeId)?.writes : plan.nodes.flatMap(({ writes }) => writes)
        if (role === 'author') require(work.received && event.paths.length && paths)
        if (role === 'setup') require(event.sha === plan.case.baseSha && event.paths.length === 0)
        require(
          paths &&
            event.paths.every((path) => paths.includes(path)) &&
            new Set(event.paths).size === event.paths.length,
        )
        work.commit = event
        break
      }
      case 'check_intent': {
        const work = attempts.get(event.attemptId)
        require(
          !stopped &&
            work &&
            work.reservation.role !== 'setup' &&
            work.commit?.sha === event.sha &&
            !work.failed &&
            !work.pending &&
            work.settled === undefined &&
            work.checksPassed &&
            !work.checks.includes(event.checkId),
        )
        const checks =
          work.reservation.role === 'author'
            ? nodes.get(work.reservation.nodeId)?.checkIds
            : grant.aggregateChecks
        require(checks?.[work.checks.length] === event.checkId)
        work.pending = event
        break
      }
      case 'check_receipt': {
        const work = attempts.get(event.attemptId)
        require(
          work?.pending?.sha === event.check.candidateSha &&
            !work.failed &&
            work.pending.checkId === event.check.checkId &&
            event.check.caseId === plan.case.caseId,
        )
        work.checks.push(event.check.checkId)
        work.checksPassed = event.check.status === 'pass'
        delete work.pending
        break
      }
      case 'settle': {
        const work = attempts.get(event.attemptId)
        require(
          work?.commit &&
            !work.pending &&
            !work.failed &&
            work.settled === undefined &&
            work.checks.length > 0 &&
            work.checksPassed === event.passed &&
            work.reservation.role !== 'setup',
        )
        work.settled = event.passed
        if (work.reservation.role === 'author') {
          openAuthors--
          if (event.passed) {
            require(work.checks.length === nodes.get(work.reservation.nodeId)?.checkIds.length)
            outputs.set(work.reservation.nodeId, work.commit.sha)
          }
        } else if (event.passed) require(work.checks.length === grant.aggregateChecks.length)
        break
      }
      case 'attempt_failure': {
        const work = attempts.get(event.attemptId)
        require(work?.reservation.role === 'author' && !work.failed && work.settled !== true)
        work.failed = true
        uncertain ||= event.reason === 'unknown_result'
        break
      }
      case 'stop':
        require(!stopped)
        stopped = true
        break
      case 'finish':
        if (uncertain) require(event.reason === 'unknown_result')
        if (event.reason === 'completed')
          require(!stopped && aggregate?.settled && aggregate.commit?.sha === event.candidate)
        else require(event.candidate === null)
        finished = true
        break
    }
  }
}
