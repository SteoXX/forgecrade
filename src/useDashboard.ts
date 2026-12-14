import { useCallback, useEffect, useRef, useState } from 'react'
import {
  Dashboard,
  type DashboardStart,
  type FormatCommand,
  type IntegrationDecision,
} from '@forgecrade/contracts'

type Command = IntegrationDecision | DashboardStart | { minutes: FormatCommand }
const endpoint = '/api/beta'
type Connection = 'loading' | 'online' | 'offline' | 'expired' | 'sending' | 'unknown'

export function useDashboard() {
  const [data, setData] = useState<Dashboard>()
  const [state, setState] = useState<Connection>('loading')
  const [notice, setNotice] = useState('')
  const [now, setNow] = useState(Date.now)
  const pending = useRef<AbortController | null>(null)
  const suspended = useRef(false)
  const request = useCallback(async (command?: Command) => {
    if (pending.current && !command) return
    pending.current?.abort()
    const controller = new AbortController()
    pending.current = controller
    const timeout = setTimeout(() => controller.abort(), 12000)
    let uncertain = Boolean(command)
    if (command) {
      setNotice('')
      setState('sending')
    }
    try {
      let response = await fetch(endpoint, {
        signal: controller.signal,
        ...(command && {
          method: 'POST',
          headers: { 'Content-Type': 'application/json', 'X-Forgecrade': 'invoice-v1' },
          body: JSON.stringify(command),
        }),
      })
      if (pending.current !== controller) return
      if (command && response.status === 409) {
        uncertain = false
        const failure: unknown = await response.json()
        if (pending.current !== controller) return
        setNotice(
          failure &&
            typeof failure === 'object' &&
            'code' in failure &&
            failure.code === 'invalidated'
            ? 'Integrazione invalidata. Controlla nel log se la decisione era già stata registrata.'
            : 'Richiesta in conflitto. Verifica lo stato aggiornato prima di procedere.',
        )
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
    notice,
    state,
    now,
    decide: request,
    minutesCommand: (minutes: FormatCommand) => void request({ minutes }),
    runPlanCommand: (action: DashboardStart['action']) =>
      void request({
        action,
        project: 'invoice-toy',
        key: crypto.randomUUID(),
        run: data?.plan?.seed.run ?? crypto.randomUUID(),
      }),
    refresh() {
      if (state === 'expired' || state === 'unknown') location.reload()
      else void request()
    },
  }
}
