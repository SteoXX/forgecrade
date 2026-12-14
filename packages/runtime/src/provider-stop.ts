// Treat provider reports as untrusted. Never expose a detail string or infer
// permission to retry from a message, status, or elapsed time.
const known = new Map<string, StopCode>([
  ['rate_limit_exceeded', 'rate_limit'],
  ['rate_limit', 'rate_limit'],
  ['too_many_requests', 'rate_limit'],
  ['usage_limit_reached', 'quota'],
  ['quota_exceeded', 'quota'],
  ['insufficient_quota', 'quota'],
  ['authentication_required', 'auth'],
  ['unauthorized', 'auth'],
  ['authentication_error', 'auth'],
  ['timeout', 'timeout'],
  ['deadline_exceeded', 'timeout'],
  ['model_not_available', 'provider'],
  ['model_not_found', 'provider'],
  ['provider_unavailable', 'provider'],
])
export type StopCode = 'rate_limit' | 'quota' | 'auth' | 'timeout' | 'provider'
export class ProviderStop extends Error {
  constructor(readonly reason: StopCode) {
    super('Provider paused')
  }
}
export function checkProvider(report: unknown, onStop?: (error: ProviderStop) => void) {
  if (report === null) return
  const code = typeof report === 'object' && report && 'code' in report ? report.code : report
  const reason = typeof code === 'string' ? known.get(code) : undefined
  if (reason) {
    const error = new ProviderStop(reason)
    // Fence sibling authorizations before yielding back through the async adapter.
    onStop?.(error)
    throw error
  }
  throw new Error('Unconfirmed provider result')
}
export function stopReason(error: unknown, signal: AbortSignal) {
  if (error instanceof ProviderStop) return error.reason
  if (
    (signal.aborted &&
      signal.reason instanceof DOMException &&
      signal.reason.name === 'TimeoutError') ||
    (error instanceof DOMException && error.name === 'TimeoutError')
  )
    return 'timeout'
  return undefined
}
