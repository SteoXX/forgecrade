import { useCallback, useEffect, useRef, useState } from 'react'
import {
  fixtureProject,
  Projection,
  type Audit,
  type Run,
  type Status,
} from '@forgecrade/contracts'
import {
  ArrowUpRight,
  CircleAlert,
  CircleCheck,
  CircleDashed,
  CirclePause,
  Database,
  GitCommitHorizontal,
  RefreshCw,
  ShieldCheck,
} from 'lucide-react'
import { Brand, ThemeSwitch } from './shared'
import { Button } from './components/ui/button'
import './workspace.css'

const tasks: Record<Run['task'], string> = {
  'export-orders': 'Esportazione ordini in CSV',
  'theme-tokens': 'Aggiornamento token di colore',
  'verify-cache': 'Verifica della cache CI',
}
const states = {
  expired: ['Richiesta scaduta', CircleAlert, 'warning'],
  queued: ['In coda', CircleDashed, 'muted'],
  running: ['In corso', CircleDashed, 'blue'],
  paused: ['Da riconciliare', CirclePause, 'warning'],
  awaiting_approval: ['In attesa di decisione', ShieldCheck, 'blue'],
  failed: ['Errore simulato', CircleAlert, 'bad'],
  cancelled: ['Annullata', CirclePause, 'muted'],
  completed: ['Completata', CircleCheck, 'positive'],
} as const
const messages: Record<Status, string> = {
  queued: 'La richiesta è registrata e attende l’invio.',
  running: 'La fixture ha preso in carico la richiesta.',
  paused:
    'L’esito della scrittura è incerto. La richiesta resta sospesa per evitare un secondo invio.',
  awaiting_approval:
    'Il risultato della fixture è pronto. La decisione si registra soltanto dalla CLI locale.',
  failed: 'La fixture ha restituito un errore. Nessun nuovo tentativo è stato avviato.',
  cancelled: 'La run è stata annullata.',
  completed: 'Il risultato della fixture è stato approvato. Nessun repository è stato modificato.',
}
const events: Record<Audit['kind'], string> = {
  requested: 'Richiesta registrata',
  dispatched: 'Invio registrato',
  uncertain: 'Esito da riconciliare',
  observed: 'Stato della fixture acquisito',
  approved: 'Risultato approvato',
  rejected: 'Risultato rifiutato',
}
const clock = new Intl.DateTimeFormat('it-IT', {
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
})
function displayStatus(run: Run, now: number) {
  return run.approval && run.approval.expiresAt <= now ? 'expired' : run.status
}
function Badge({ status }: { status: Status | 'expired' }) {
  const [label, Icon, color] = states[status]
  return (
    <span className="fixture-state" style={{ color: 'var(--' + color + ')' }}>
      <Icon />
      {label}
    </span>
  )
}
function Detail({ run, entries, now }: { run: Run; entries: Audit[]; now: number }) {
  const expired = displayStatus(run, now) === 'expired'
  return (
    <section className="fixture-detail" aria-labelledby="selected-title">
      <div className="fixture-line">
        <span className="eyebrow muted">{run.runId}</span>
        <Badge status={displayStatus(run, now)} />
      </div>
      <h2 id="selected-title">{tasks[run.task]}</h2>
      <p>
        {expired
          ? 'Richiesta scaduta. La run resta sospesa e la CLI rifiuta decisioni tardive.'
          : messages[run.status]}
      </p>
      <div className="fixture-revision mono">
        <GitCommitHorizontal /> {run.baseSha.slice(0, 12)} <span>v{run.version}</span>
      </div>
      <div className="fixture-line">
        <h3>Registro eventi</h3>
        <span className="eyebrow muted">Ora locale</span>
      </div>
      <ol>
        {entries.map((event) => (
          <li key={event.sequence}>
            <span className="mono muted">#{String(event.sequence).padStart(2, '0')}</span>
            <span>{events[event.kind]}</span>
            <time className="mono muted" dateTime={new Date(event.at).toISOString()}>
              {clock.format(event.at)}
            </time>
          </li>
        ))}
      </ol>
      {run.approval && (
        <p className="expiry">
          Scadenza della richiesta · {new Date(run.approval.expiresAt).toLocaleString('it-IT')}
        </p>
      )}
    </section>
  )
}

type Connection = 'loading' | 'ready' | 'offline' | 'expired'
const labels = {
  loading: 'Lettura in corso…',
  ready: 'Dati aggiornati',
  offline: 'Connessione interrotta',
  expired: 'Sessione scaduta',
}
export default function Workspace() {
  const [data, setData] = useState<Projection>()
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    const next = data?.runs.reduce((deadline, run) => {
      const expires = run.approval?.expiresAt
      return expires && expires > now ? Math.min(deadline, expires) : deadline
    }, Infinity)
    if (!next || !Number.isFinite(next)) return
    const id = window.setTimeout(
      () => setNow(Date.now()),
      Math.min(2147483647, Math.max(1, next - Date.now() + 1)),
    )
    return () => window.clearTimeout(id)
  }, [now, data])
  const [connection, setConnection] = useState<Connection>('loading')
  const pending = useRef<AbortController | null>(null)
  const [selection, setSelection] = useState(location.hash.slice(1))
  const refresh = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    if (location.hash) refresh.current?.focus()
  }, [])
  const read = useCallback(async () => {
    pending.current?.abort()
    const controller = new AbortController()
    pending.current = controller
    try {
      const response = await fetch('/api/projects/' + fixtureProject, {
        cache: 'no-store',
        signal: AbortSignal.any([controller.signal, AbortSignal.timeout(8000)]),
      })
      if (response.status === 401) {
        if (!controller.signal.aborted) setConnection('expired')
        return
      }
      if (!response.ok) throw new Error()
      const projection = Projection.parse(await response.json())
      if (projection.projectId !== fixtureProject) throw new Error()
      if (!controller.signal.aborted) {
        setNow(Date.now())
        setData(projection)
        setConnection('ready')
      }
    } catch {
      if (!controller.signal.aborted) setConnection('offline')
    }
  }, [])
  useEffect(() => {
    void read()
    return () => pending.current?.abort()
  }, [read])
  const active = data?.runs.find((r) => r.runId === selection) ?? data?.runs[0]
  function reload() {
    if (connection === 'loading') return
    if (connection === 'expired') {
      if (active) history.replaceState(null, '', '#' + active.runId)
      location.reload()
      return
    }
    setConnection('loading')
    void read()
  }
  return (
    <div className="fixture">
      <header>
        <Brand />
        <div className="fixture-tools">
          <a href="/app">
            Demo M0 <ArrowUpRight />
          </a>
          <ThemeSwitch />
        </div>
      </header>
      <main id="main" tabIndex={-1}>
        <div className="fixture-line intro">
          <div>
            <div className="eyebrow">
              <Database /> SQLite locale · Sola lettura
            </div>
            <h1>Stato delle run</h1>
            <p>
              Progetto <strong>{fixtureProject}</strong> · Fixture sintetica, nessun provider reale.
            </p>
          </div>
          <div className="fixture-connection">
            <span role="status" aria-live="polite">
              {labels[connection]}
              {data && (connection === 'offline' || connection === 'expired')
                ? ' · Ultimi dati disponibili'
                : ''}
            </span>
            <Button
              ref={refresh}
              variant="outline"
              aria-disabled={connection === 'loading'}
              onClick={reload}
            >
              <RefreshCw />
              {connection === 'offline'
                ? 'Riprova'
                : connection === 'expired'
                  ? 'Riapri sessione'
                  : 'Aggiorna'}
            </Button>
          </div>
        </div>
        {active && data ? (
          <div className="fixture-body">
            <section className="fixture-list" aria-label="Run della fixture">
              <h2 className="eyebrow muted">Run registrate · {data.runs.length}</h2>
              {data.runs.map((run) => (
                <button
                  type="button"
                  key={run.runId}
                  aria-pressed={run.runId === active.runId}
                  onClick={() => {
                    setSelection(run.runId)
                    history.replaceState(null, '', '#' + run.runId)
                  }}
                >
                  <span className="mono muted">#{run.runId.slice(4)}</span>
                  <span>
                    <b>{tasks[run.task]}</b>
                    <Badge status={displayStatus(run, now)} />
                  </span>
                </button>
              ))}
            </section>
            <Detail
              run={active}
              now={now}
              entries={data.events.filter((e) => e.runId === active.runId)}
            />
          </div>
        ) : (
          <p className="fixture-empty">
            {data
              ? 'Nessuna run registrata.'
              : connection === 'loading'
                ? 'Caricamento delle run…'
                : 'Proiezione non disponibile. Riapri la console locale o riprova.'}
          </p>
        )}
        <a href="/beta" className="mr-6 mt-6 inline-flex items-center gap-2 text-sm">
          Beta locale <ArrowUpRight />
        </a>
        <a className="mt-6 inline-flex items-center gap-2 text-sm" href="/task">
          Apri il task sintetico <ArrowUpRight />
        </a>
      </main>
    </div>
  )
}
