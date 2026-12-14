import { createHash } from 'node:crypto'
import type {
  PlanV1,
  PreviewContextV1,
  PreviewManifestV1,
  PreviewOutcomeV1,
  PreviewRefusal,
} from '@forgecrade/contracts'

export function previewDigest(value: Buffer | string) {
  return createHash('sha256').update(value).digest('hex')
}

export function previewPolicyDigest(
  manifest: PreviewManifestV1,
  provenance: PreviewContextV1['provenance'],
) {
  return previewDigest(previewJson({ manifest, provenance }))
}

// The v1 format uses ASCII field names, preserves array order and rejects
// non-integer numbers. Serialize keys explicitly, including numeric-looking keys.
export function previewJson(value: unknown): string {
  if (
    value === null ||
    typeof value === 'string' ||
    typeof value === 'boolean' ||
    (typeof value === 'number' && Number.isSafeInteger(value))
  )
    return JSON.stringify(value)
  if (Array.isArray(value)) return '[' + value.map(previewJson).join(',') + ']'
  if (typeof value !== 'object' || value === null) throw new Error('Invalid v1 JSON')
  return (
    '{' +
    Object.entries(value)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .map(([key, item]) => JSON.stringify(key) + ':' + previewJson(item))
      .join(',') +
    '}'
  )
}

export class PreviewError extends Error {
  constructor(readonly reason: PreviewRefusal) {
    super(reason)
  }
}

export function previewPlan(plan: PlanV1, context: PreviewContextV1): PreviewOutcomeV1 {
  if (
    plan.runId !== context.runId ||
    plan.revision !== context.revision ||
    plan.policyDigest !== context.policyDigest ||
    previewJson(plan.case) !== previewJson(context.case)
  )
    throw new PreviewError('plan_binding')

  const { limits, nodes } = plan
  if (
    Object.keys(context.limits).some((key) => {
      const field = key as keyof PlanV1['limits']
      return limits[field] > context.limits[field]
    }) ||
    nodes.length > limits.maxNodes ||
    nodes.length + 2 > limits.maxAttempts
  )
    throw new PreviewError('budget')

  const allowedFiles = new Map(context.files.map(({ path, writable }) => [path, writable]))
  const checks = new Map(context.checks.map(({ id, timeoutMs }) => [id, timeoutMs]))
  const criteria = new Set(context.criteria.map(({ id }) => id))
  const covered = new Set<string>()
  const byId = new Map(nodes.map((node) => [node.id, node]))
  let checkMs = 0
  for (const node of nodes) {
    if (node.needs.some((parent) => !byId.has(parent)))
      throw new PreviewError('missing_predecessor')
    if (
      node.reads.some((path) => !allowedFiles.has(path)) ||
      node.writes.some((path) => allowedFiles.get(path) !== true)
    )
      throw new PreviewError('file_scope')
    for (const id of node.checkIds) {
      const timeout = checks.get(id)
      if (timeout === undefined) throw new PreviewError('check_scope')
      checkMs += timeout
    }
    for (const criterion of node.criteria) {
      if (!criteria.has(criterion)) throw new PreviewError('criterion_coverage')
      covered.add(criterion)
    }
  }
  if (covered.size !== criteria.size) throw new PreviewError('criterion_coverage')
  if (checkMs > limits.executionMs) throw new PreviewError('budget')

  const ancestors = new Map<string, Set<string>>()
  const visiting = new Set<string>()
  function visit(id: string): Set<string> {
    const known = ancestors.get(id)
    if (known) return known
    if (visiting.has(id)) throw new PreviewError('cycle')
    const node = byId.get(id)
    if (!node) throw new PreviewError('missing_predecessor')
    visiting.add(id)
    const parents = new Set<string>()
    for (const parent of node.needs) {
      parents.add(parent)
      for (const ancestor of visit(parent)) parents.add(ancestor)
    }
    visiting.delete(id)
    ancestors.set(id, parents)
    return parents
  }
  for (const node of nodes) visit(node.id)

  for (const [index, a] of nodes.entries()) {
    for (const b of nodes.slice(index + 1)) {
      if (ancestors.get(a.id)?.has(b.id) || ancestors.get(b.id)?.has(a.id)) continue
      if (
        a.writes.some((path) => b.writes.includes(path) || b.reads.includes(path)) ||
        b.writes.some((path) => a.reads.includes(path))
      )
        throw new PreviewError('unordered_access')
    }
  }
  return {
    kind: 'proposal',
    plan,
    planDigest: previewDigest(previewJson(plan)),
    order: [...ancestors.keys()],
  }
}
