import { useCallback, useEffect, useRef, useState } from 'react'
import { TaskEvent, TaskView, taskScope, type TaskCommand } from '@forgecrade/contracts'
import { CircleCheck, FilePlus2, GitBranch, ShieldCheck } from 'lucide-react'
import { Brand, ThemeSwitch } from './shared'
import { Button } from './components/ui/button'
import './workspace.css'
import './task.css'

const endpoint = '/api/tasks/atlas-toy/run-001'
const labels: Record<TaskEvent['status'], string> = {
  registered: 'Progetto registrato',
  queued: 'Task in coda',
  dispatched: 'Invio registrato',
  paused: 'Da riconciliare',
  testing: 'Verifica del worktree',
  failed: 'Verifica fallita',
  awaiting_approval: 'In attesa di decisione',
  invalidated: 'Evidenza non più valida',
  approved: 'Risultato approvato',
  rejected: 'Risultato rifiutato',
}
function ended(view: TaskView) {
  return ['failed', 'invalidated', 'approved', 'rejected'].includes(
    view.events.at(-1)?.status ?? '',
  )
}
function useTask() {
  const [view, setView] = useState<TaskView>()
  const latest = useRef<TaskView | undefined>(undefined)
  const [online, setOnline] = useState(false)
  const [error, setError] = useState(false)
  const [busy, setBusy] = useState(false)
  const merge = useCallback((snapshot: TaskView) => {
    const previous = latest.current
    if (previous && previous.events.length > snapshot.events.length) return
    if (
      previous?.events.some(
        (event, i) => JSON.stringify(event) !== JSON.stringify(snapshot.events[i]),
      )
    )
      throw new Error()
    latest.current = snapshot
    setView(snapshot)
  }, [])
  useEffect(() => {
    const controller = new AbortController()
    let source: EventSource | undefined
    function fail() {
      if (controller.signal.aborted) return
      source?.close()
      setError(true)
      setOnline(false)
    }
    async function connect() {
      const response = await fetch(endpoint, { signal: controller.signal })
      if (!response.ok) throw new Error()
      const data = TaskView.parse(await response.json())
      if (controller.signal.aborted) return
      merge(data)
      if (ended(data)) {
        setOnline(true)
        return
      }
      source = new EventSource(endpoint + '/events')
      source.onopen = () => setOnline(true)
      source.onerror = () => setOnline(false)
      source.onmessage = ({ data, lastEventId }) => {
        try {
          const current = latest.current
          const event = TaskEvent.parse(JSON.parse(data))
          if (!current || String(event.sequence) !== lastEventId) throw new Error()
          const prior = current.events[event.sequence - 1]
          if (prior && JSON.stringify(prior) === JSON.stringify(event)) {
            if (ended(current)) source?.close()
            return
          }
          const next = TaskView.parse({ ...current, events: [...current.events, event] })
          merge(next)
          if (ended(next)) source?.close()
        } catch {
          fail()
        }
      }
    }
    void connect().catch(fail)
    return () => {
      controller.abort()
      source?.close()
    }
  }, [merge])
  async function send(command: TaskCommand) {
    setBusy(true)
    try {
      const response = await fetch(endpoint, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'X-Forgecrade': 'task-v1' },
        body: JSON.stringify(command),
      })
      if (!response.ok) throw new Error()
      merge(TaskView.parse(await response.json()))
    } catch {
      setError(true)
    } finally {
      setBusy(false)
    }
  }
  // The POST can confirm a terminal state while the event stream is disconnected.
  return { view, send, busy, online: online || (view !== undefined && ended(view)), error }
}

export default function Task() {
  const { view, send, busy, online, error } = useTask()
  const events = view?.events ?? []
  const last = events.at(-1)
  const confirmation = useRef<HTMLDivElement>(null)
  const decisionSent = useRef(false)
  useEffect(() => {
    if (!decisionSent.current || busy) return
    if (!error && last?.status !== 'approved' && last?.status !== 'rejected') return
    decisionSent.current = false
    if (document.activeElement !== document.body) return
    confirmation.current?.focus({ preventScroll: true })
    confirmation.current?.scrollIntoView({ block: 'center' })
  }, [busy, error, last?.status])
  const registration = events.find((e) => e.status === 'registered')
  const review = events.find((e) => e.status === 'awaiting_approval')
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    if (last?.status !== 'awaiting_approval') return
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [last?.status])
  const expired = last?.status === 'awaiting_approval' && last.gate.expiresAt <= now
  const ready = online && !busy && !error && !expired
  const title = expired
    ? 'Decisione scaduta'
    : last
      ? labels[last.status]
      : 'Progetto da registrare'
  return (
    <div className="fixture task">
      <header>
        <Brand />
        <div className="fixture-tools">
          <a href="/workspace">Stato run</a>
          <ThemeSwitch />
        </div>
      </header>
      <main id="main" tabIndex={-1}>
        <div className="fixture-line intro">
          <div>
            <div className="eyebrow">
              <GitBranch />
              Atlas Toy · Run 001
            </div>
            <h1>Genera la prova di esecuzione</h1>
            <p>Un file in un worktree isolato. Il repository originale resta invariato.</p>
          </div>
          <div ref={confirmation} tabIndex={-1} role="status" className="task-status">
            {error
              ? 'Conferma non disponibile'
              : busy
                ? 'Invio in corso…'
                : !view
                  ? 'Caricamento…'
                  : !online
                    ? 'Riconnessione…'
                    : title}
          </div>
        </div>
        {(error || (!online && view)) && (
          <div className="task-alert">
            <p>Rileggi il registro prima di procedere.</p>
            <Button variant="outline" onClick={() => location.reload()}>
              Riapri sessione
            </Button>
          </div>
        )}
        {view && (
          <div className="fixture-body">
            <aside aria-label="Cronologia del task">
              <h2 className="eyebrow muted">Registro locale</h2>
              <p>
                {registration?.runtime === 't3' ? 'T3 · Peer sintetico' : 'Runtime simulato'} ·
                Tentativo 1
              </p>
              <ol>
                {events.map((e) => (
                  <li key={e.sequence}>
                    <span className="mono muted">0{e.sequence}</span>
                    <div>
                      {labels[e.status]}
                      <time className="mono muted" dateTime={new Date(e.at).toISOString()}>
                        {new Date(e.at).toLocaleTimeString('it-IT')}
                      </time>
                    </div>
                  </li>
                ))}
              </ol>
            </aside>
            <section className="fixture-detail" aria-labelledby="task-title">
              <div className="fixture-line">
                <span className="mono inline-flex items-center gap-2">
                  <FilePlus2 /> evidence.txt
                </span>
                {review && (
                  <span className="fixture-state">
                    <CircleCheck /> Test superato
                  </span>
                )}
              </div>
              <h2 id="task-title">{review ? 'Revisione del diff' : title}</h2>
              {!registration && (
                <>
                  <p>
                    Registra il repository sintetico Atlas Toy, senza remoti. Il task aggiungerà una
                    riga di testo in un nuovo file.
                  </p>
                  <Button
                    variant="accent"
                    disabled={!ready}
                    onClick={() => send({ ...taskScope, op: 'register', key: 'register-toy' })}
                  >
                    Registra progetto
                  </Button>
                </>
              )}
              {registration && (
                <div className="task-meta">
                  <p>Branch di lavoro</p>
                  <code>{taskScope.branch}</code>
                  <p>Revisione di base</p>
                  <code>{registration.baseSha}</code>
                </div>
              )}
              {last?.status === 'registered' && (
                <Button
                  variant="accent"
                  disabled={!ready}
                  onClick={() =>
                    send({ ...taskScope, op: 'start', baseSha: last.baseSha, key: 'start-toy' })
                  }
                >
                  Avvia task
                </Button>
              )}
              {last?.status === 'paused' && (
                <p>Esito incerto. L’invio resta sospeso fino alla riconciliazione.</p>
              )}
              {last?.status === 'failed' && <p>Il risultato non può essere approvato.</p>}
              {review && (
                <>
                  <pre>
                    {review.diff
                      .split('\n')
                      .slice(2)
                      .join('\n')
                      .replace(/^index .*\n/, '')}
                  </pre>
                  <div className="task-meta">
                    <p>SHA-256 del diff</p>
                    <code>{review.gate.diffHash}</code>
                  </div>
                  <h3 className="inline-flex items-center gap-2">
                    <ShieldCheck /> Registro locale · Rischio basso
                  </h3>
                  <p>
                    La decisione salva solo l’esito di questa revisione. Nessun merge o invio
                    remoto.
                  </p>
                  {last?.status === 'awaiting_approval' && (
                    <>
                      <p className="expiry">
                        {expired ? 'Scaduta il' : 'Scade il'}{' '}
                        {new Date(last.gate.expiresAt).toLocaleString('it-IT')}
                      </p>
                      <div className="task-actions">
                        {(['approve', 'reject'] as const).map((choice) => (
                          <Button
                            key={choice}
                            disabled={!ready}
                            variant={choice === 'approve' ? 'accent' : 'outline'}
                            onClick={() => {
                              decisionSent.current = true
                              void send({
                                ...taskScope,
                                op: 'decide',
                                key: 'review-' + last.gate.id,
                                gate: last.gate,
                                choice,
                              })
                            }}
                          >
                            {choice === 'approve' ? 'Approva risultato' : 'Rifiuta'}
                          </Button>
                        ))}
                      </div>
                    </>
                  )}
                  {last?.status === 'invalidated' && (
                    <p>Il contenuto o lo stato del runtime è cambiato. La richiesta è chiusa.</p>
                  )}
                </>
              )}
            </section>
          </div>
        )}
      </main>
    </div>
  )
}
