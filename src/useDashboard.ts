import { useCallback, useEffect, useRef, useState } from 'react'
import { Dashboard, type IntegrationDecision } from '@forgecrade/contracts'

const endpoint = '/api/beta'
type Connection = 'loading' | 'online' | 'offline' | 'expired' | 'sending' | 'unknown'

export function useDashboard() {
  const [data, setData] = useState<Dashboard>()
  const [state, setState] = useState<Connection>('loading')
  const [conflict, setConflict] = useState(false)
  const [now, setNow] = useState(Date.now)
  const pending = useRef<AbortController | null>(null)
  const suspended = useRef(false)
  const request = useCallback(async (decision?: IntegrationDecision) => {
    if (pending.current && !decision) return
    pending.current?.abort()
    const controller = new AbortController()
    pending.current = controller
    const timeout = setTimeout(() => controller.abort(), 12000)
    let uncertain = Boolean(decision)
    if (decision) {
      setConflict(false)
      setState('sending')
    }
    try {
      let response = await fetch(endpoint, {
        signal: controller.signal,
        ...(decision && {
          method: 'POST',
          headers: { 'Content-Type': 'application/json', 'X-Forgecrade': 'invoice-v1' },
          body: JSON.stringify(decision),
        }),
      })
      if (pending.current !== controller) return
      if (decision && response.status === 409) {
        uncertain = false
        setConflict(true)
        response = await fetch(endpoint, { signal: controller.signal })
        if (pending.current !== controller) return
      }
      if (response.status === 401) {
        suspended.current = true
        setState('expired')
        return
      }
      if (!response.ok) throw new Error()
      const next = Dashboard.parse(await response.json())
      if (pending.current !== controller) return
      setData(next)
      setNow(Date.now())
      setState('online')
    } catch {
      if (pending.current !== controller) return
      // An uncertain write is never repeated by the refresh loop.
      suspended.current = uncertain
      setState(uncertain ? 'unknown' : 'offline')
    } finally {
      clearTimeout(timeout)
      if (pending.current === controller) pending.current = null
    }
  }, [])
  useEffect(() => {
    void request()
    const poll = setInterval(() => {
      setNow(Date.now())
      if (!document.hidden && !suspended.current) void request()
    }, 2000)
    return () => {
      clearInterval(poll)
      pending.current?.abort()
      pending.current = null
    }
  }, [request])
  return {
    data,
    conflict,
    state,
    now,
    decide: request,
    refresh() {
      if (state === 'expired' || state === 'unknown') location.reload()
      else void request()
    },
  }
}
