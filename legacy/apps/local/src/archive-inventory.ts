import { privateBranch } from './pilot-base.js'
import { isDeepStrictEqual } from 'node:util'
import { existsSync, lstatSync, readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { z } from 'zod'
import {
  destination,
  FormatEvidence,
  FormatGate,
  FormatProject,
  FormatStart,
  formatRef,
  taskScope,
  workRef,
  parseSuggestion,
  parseMinutesVerdict,
  PlanTurn,
} from '@forgecrade/contracts'
import { turnIntent, turnReceipt, ensure, directory } from '@forgecrade/runtime'
import type { inventory } from '@forgecrade/store'
import { confirm, deliveryProof } from './format-git.js'
import {
  registry,
  review,
  decision,
  validMinutesDecision,
  readVetoProof,
  validMinutesVeto,
} from './format.js'
import { unfinished, type History } from './archive-git.js'

export function readBytes(path: string, max = 65536) {
  directory(dirname(path))
  const info = lstatSync(path)
  ensure(info.isFile() && info.nlink === 1 && info.size > 0 && info.size <= max)
  return readFileSync(path)
}
export function json(path: string, max?: number): unknown {
  return JSON.parse(readBytes(path, max).toString())
}
const minutes = z.strictObject({
  project: FormatProject,
  start: FormatStart.optional(),
  gate: FormatGate.optional(),
  evidence: FormatEvidence.optional(),
  review: review.optional(),
  decision: decision.optional(),
  publication: z
    .strictObject({
      ref: z.literal(formatRef),
      candidate: PlanTurn.shape.inputSha,
      attribution: z.string().max(64),
    })
    .optional(),
  failed: z.literal(true).optional(),
})
export const records = z.strictObject({
  minutes: minutes.optional(),
  held: z
    .array(z.strictObject({ run: z.uuid(), attempt: z.uuid(), commit: PlanTurn.shape.inputSha }))
    .max(128),
  receipts: z.array(z.strictObject({ intent: turnIntent, receipt: turnReceipt })).max(512),
})
type Records = z.infer<typeof records>
export function readMinutes(root: string) {
  const path = join(root, 'minutes')
  if (!existsSync(path)) return
  directory(path)
  const get = (name: string) => {
    const file = join(path, name + '.json')
    return existsSync(file) ? json(file, 131072) : undefined
  }
  if (!existsSync(join(path, 'registry.json'))) {
    ensure(!existsSync(join(path, 'repo')))
    return
  }
  const { base, run, repo, inode } = registry.parse(get('registry'))
  ensure(repo === join(path, 'repo') && String(lstatSync(directory(repo)).ino) === inode)
  const m = minutes.parse({
    project: { base, run },
    start: get('start'),
    gate: get('gate'),
    evidence: get('evidence'),
    review: get('review'),
    decision: get('decision'),
    failed: get('failed'),
  })
  if (
    m.decision?.action === 'approve' &&
    !m.failed &&
    validMinutesDecision(m.project, m.gate, m.decision, m.evidence, m.review)
  ) {
    try {
      m.publication = confirm(repo, run, m.decision.candidate, base)
    } catch {
      // The authorization was consumed. Preserve history without claiming delivery.
    }
  }
  return m
}
// Build the required set from replayed journals, never from filenames or a manifest-provided path.
export function histories(db: ReturnType<typeof inventory>, data: Records, root?: string) {
  const list: History[] = []
  let held = 0
  let unresolved = 0,
    index = 0
  function repo(area: string, base: string) {
    const h: History = {
      area,
      base,
      commits: [base],
      refs: {
        ['refs/heads/' + (area.startsWith('workflows/') ? privateBranch(base) : 'main')]: base,
      },
    }
    list.push(h)
    return h
  }
  function turn(
    h: History,
    key: string,
    t: PlanTurn,
    expected: string | RegExp,
    version?: 2,
    verified?: Records['receipts'][number],
  ) {
    const file = root && join(root, h.area, 't3-receipts', key)
    if (file)
      data.receipts.push(
        verified ?? {
          intent: turnIntent.parse(json(file + '.intent')),
          receipt: turnReceipt.parse(json(file + '.receipt')),
        },
      )
    const item = data.receipts[index++]
    if (!item) throw new Error('Missing turn')
    const { intent, receipt } = item
    ensure(
      intent.key === key &&
        intent.sha === t.inputSha &&
        intent.dispatchVersion === version &&
        isDeepStrictEqual(receipt.turn, t),
    )
    ensure(
      typeof expected === 'string' ? receipt.output === expected : expected.test(receipt.output),
    )
    h.refs['refs/heads/factory/' + (version === 2 ? key.slice(0, 36) + '/' + key.slice(37) : key)] =
      t.inputSha
    h.commits.push(t.inputSha)
    return receipt.output
  }
  const task = db.task.events[0]
  if (task?.status === 'registered') {
    const h = repo('toy', task.baseSha)
    if (db.task.events.some((e) => e.status === 'testing'))
      h.refs['refs/heads/' + taskScope.branch] = task.baseSha
    if (['dispatched', 'queued', 'testing', 'paused'].includes(db.task.events.at(-1)?.status ?? ''))
      unresolved++
  }
  const plan = db.invoice
  if (plan) {
    const h = repo('invoice', plan.seed.baseSha)
    for (const job of plan.reviews) {
      h.commits.push(job.sha, ...job.parents)
      if (job.turn)
        turn(
          h,
          plan.seed.run + '-' + job.task + '-' + job.attempt,
          job.turn,
          /^\d{1,3}$/,
          plan.seed.dispatchVersion,
        )
    }
    if (plan.candidate)
      turn(
        h,
        plan.seed.run + '-review',
        plan.candidate.turn,
        (plan.candidate.pass ? 'APPROVE ' : 'REJECT ') + plan.candidate.sha,
        plan.seed.dispatchVersion,
      )
    if (plan.gate?.candidateSha) h.commits.push(plan.gate.candidateSha)
    if (plan.integratedSha) {
      h.commits.push(plan.integratedSha)
      h.refs[destination] = plan.integratedSha
    }
    if (plan.paused || ['reserved', 'running', 'approved', 'cancelling'].includes(plan.status))
      unresolved++
  }
  const m = data.minutes
  if (m) {
    const { run, base } = m.project
    const h = repo('minutes', base)
    if (m.start) ensure(m.start.base === base && m.start.run === run)
    if (m.evidence) {
      ensure(!!m.start && m.evidence.implementation.inputSha === base)
      h.commits.push(m.evidence.candidate)
      turn(h, run + '-minutes', m.evidence.implementation, 'DONE', 2)
    }
    if (m.review?.pass === false) {
      // The review may be durable before the separate failed marker. Keep
      // the recorded claim but never assign an unrelated receipt to it.
      const key = run + '-inspect'
      const proof = root ? readVetoProof(join(root, h.area), run) : data.receipts[index]
      if (proof && validMinutesVeto(m.project, m.evidence, m.review, proof)) {
        turn(h, key, m.review.turn, /^REJECT /, 2, proof)
        if (m.gate || m.decision) unresolved++
      } else {
        if (!root && proof?.intent.key === key) index++
        unresolved++
      }
    } else {
      if (m.review) {
        ensure(m.evidence?.candidate === m.review.turn.inputSha)
        turn(h, run + '-inspect', m.review.turn, 'APPROVE ' + m.review.turn.inputSha, 2)
      }
      if (m.decision) {
        const valid =
          !m.failed && validMinutesDecision(m.project, m.gate, m.decision, m.evidence, m.review)
        if (!valid) unresolved++
        else if (m.decision.action === 'approve') {
          // Older copies contain only a decision. A matching SHA alone does
          // not attribute the original publication to this Minutes run.
          if (isDeepStrictEqual(m.publication, deliveryProof(run, m.decision.candidate)))
            h.refs[formatRef] = m.decision.candidate
          else unresolved++
        }
      } else {
        if (m.gate)
          ensure(
            m.gate.run === run &&
              m.gate.base === base &&
              !!m.review?.pass &&
              m.gate.candidate === m.evidence?.candidate,
          )
        if (m.start && !m.failed) unresolved++
      }
    }
  }
  for (const project of db.projects)
    for (const run of project.runs) {
      const p = run.planning
      if (run.status === 'checking' || run.status === 'planning' || p?.issue) unresolved++
      if (p?.turn) {
        const h = repo('workflows/suggest-' + p.id, run.sha)
        const output = parseSuggestion(turn(h, p.id + '-suggest', p.turn, /^\{/, 2))
        ensure('ops' in output && isDeepStrictEqual(output.ops, run.selection?.operations))
      }
      const flow = run.workflow
      if (!flow) continue
      if (['paused', 'running', 'approved'].includes(flow.status)) unresolved++
      if (!flow.attempts.length) continue
      const h = repo('workflows/' + run.id, run.sha)
      for (const a of flow.attempts) {
        h.commits.push(a.input, ...a.parents)
        const out = a.outcome
        if (!out) {
          const observed = root
            ? unfinished(root, h, a.id)
            : data.held.find((r) => r.run === run.id && r.attempt === a.id)?.commit
          if (observed) {
            ensure(a.task !== 'review' && a.task !== 'qa')
            if (root) data.held.push({ run: run.id, attempt: a.id, commit: observed })
            h.commits.push(observed)
            h.refs['refs/forgecrade/attempts/' + a.id] = observed
            h.held ??= []
            h.held.push({ ...a, commit: observed })
            held++
          }
          continue
        }
        h.commits.push(out.commit)
        if (out.verdict === 'written') h.refs['refs/forgecrade/attempts/' + a.id] = out.commit
        if (out.turn) {
          const role = a.task === 'examples' ? 'examples' : a.task === 'review' ? 'audit' : 'module'
          const text = turn(
            h,
            a.id + '-' + role,
            out.turn,
            role === 'audit' ? /^(?:APPROVE|REJECT) / : 'DONE',
            2,
          )
          if (role === 'audit') {
            const verdict = parseMinutesVerdict(text, a.input)
            ensure(
              verdict.pass
                ? out.verdict === 'approved'
                : out.verdict === 'rejected' && (verdict.reason ?? 'OTHER') === out.reason,
            )
          }
        }
      }
      if (flow.gate) h.commits.push(flow.gate.candidate)
      if (flow.status === 'delivered' && flow.gate) {
        // Reconstruct the historical delivery in the private copy, never visit the user's checkout.
        h.published = workRef(run.id)
        h.refs[h.published] = flow.gate.candidate
      }
    }
  ensure(data.receipts.length === index && data.held.length === held && list.length <= 64)
  return { list, unresolved }
}
