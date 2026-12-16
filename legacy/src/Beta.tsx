import { Minutes } from './Minutes'
import { lazy, Suspense, useCallback, useRef, useState, useSyncExternalStore } from 'react'
import {
  Activity,
  ArrowUpRight,
  Check,
  ChevronRight,
  CircleDashed,
  FileDiff,
  GitFork,
  FolderGit2,
  Boxes,
  Inbox,
  ListOrdered,
  PanelsTopLeft,
  RefreshCw,
  Rows3,
  Terminal,
} from 'lucide-react'
import type { BrowserPlan, BrowserTask, Dashboard } from '@forgecrade/contracts'
import { Brand, ThemeSwitch } from './shared'
import { Button } from './components/ui/button'
import { taskLabel } from './task-labels'
import { useDashboard } from './useDashboard'
import { PlanReview } from './PlanReview'
import './beta.css'

const Projects = lazy(() => import('./Projects'))
const connection = {
  loading: 'Lettura del registro…',
  online: 'Connesso · ogni 2 s',
  offline: 'Dati non aggiornati · riconnessione…',
  expired: 'Sessione scaduta',
  sending: 'Invio della richiesta…',
  unknown: 'Esito non confermato. Rileggi il registro.',
}
const statuses: Record<BrowserPlan['status'], string> = {
  running: 'Piano in corso',
  reserved: 'Turni prenotati',
  cancelling: 'Annullamento in corso',
  cancelled: 'Piano annullato',
  budget_exhausted: 'Limite raggiunto',
  exhausted: 'Tentativi esauriti',
  awaiting_approval: 'In attesa di decisione',
  approved: 'Approvato · esito da verificare',
  rejected: 'Integrazione rifiutata',
  invalidated: 'Evidenza invalidata',
  conflict: 'Conflitto',
  integrated: 'Fattura integrata',
}
type Entry = BrowserPlan['log'][number]
const eventNames: Record<Entry['kind'], string> = {
  planned: 'Piano creato',
  reserved: 'Turni prenotati',
  heartbeat: 'Lease rinnovata',
  controlled: 'Comando locale',
  stopped: 'Gruppo fermato',
  limited: 'Limite raggiunto',
  reviewed: 'Controlli registrati',
  'candidate-reserved': 'Turno di revisione prenotato',
  'dashboard-requested': 'Comando Dashboard registrato',
  unconfirmed: 'Arresto del turno da verificare',
  reclaimed: 'Riconciliazione avviata',
  'candidate-reviewed': 'Revisione del candidato registrata',
  'candidate-paused': 'Revisione in pausa',
  requested: 'Integrazione richiesta',
  decided: 'Decisione registrata',
  conflict: 'Conflitto rilevato',
  invalidated: 'Evidenza invalidata',
  integrated: 'Riferimento creato',
}
const details: Record<NonNullable<Entry['detail'] | BrowserPlan['hold']>, string> = {
  pause: 'pausa',
  resume: 'ripresa',
  cancel: 'annullamento',
  approve: 'approvazione',
  reject: 'rifiuto',
  unconfirmed: 'termine del turno da confermare',
  uncertain: 'esito incerto',
  expired: 'scadenza',
  interrupted: 'interruzione',
  turns: 'turni',
  duration: 'durata',
}
function planStatus(plan: Dashboard['plan'], now: number) {
  if (!plan) return 'Da avviare'
  if (plan.hold && ['reserved', 'running', 'cancelling'].includes(plan.status))
    return 'Da riconciliare · ' + details[plan.hold]
  if (plan.status === 'awaiting_approval' && plan.gate && now >= plan.gate.expiresAt)
    return 'Decisione scaduta'
  if (plan.paused && ['reserved', 'running', 'awaiting_approval'].includes(plan.status))
    return 'In pausa'
  return statuses[plan.status] + (plan.limit ? ' · ' + details[plan.limit] : '')
}

function ActivityLog({ events }: { events: (Entry | BrowserTask['events'][number])[] }) {
  return (
    <>
      <p>Registro locale redatto · fino a 40 eventi recenti</p>
      <ol className="activity-log">
        {events
          .slice()
          .reverse()
          .map((e) => (
            <li key={e.sequence}>
              <span className="mono muted">#{e.sequence}</span>
              <span>
                {'status' in e
                  ? taskLabel(e)
                  : eventNames[e.kind] + (e.detail ? ' · ' + details[e.detail] : '')}
              </span>
              <time className="mono muted" dateTime={new Date(e.at).toISOString()}>
                {new Date(e.at).toLocaleString('it-IT')}
              </time>
            </li>
          ))}
      </ol>
      {!events.length && <p>Nessun evento registrato.</p>}
    </>
  )
}

function Modules({ plan }: { plan: BrowserPlan }) {
  const reserved = plan.status === 'reserved'
  const latest = new Map(plan.reviews.map((review) => [review.task, review]))
  return (
    <>
      <div className="module-grid">
        {plan.seed.graph.nodes.map(({ id, needs }, i) => {
          const review = latest.get(id)
          const pending = reserved && plan.pending.find((job) => job.task === id)
          const pass = review?.arithmetic.pass && review.scope.pass
          return (
            <div key={id}>
              <span className="mono muted">0{i + 1}</span>
              <div>
                <b>{id}</b>
                <p>{needs.length ? 'Dopo ' + needs.join(' + ') : 'Dalla base'}</p>
              </div>
              <span className={pass ? 'positive' : ''}>
                {pass ? <Check /> : <CircleDashed />}
                {pass
                  ? 'Verificato'
                  : pending
                    ? 'Prenotato'
                    : plan.status === 'cancelled'
                      ? 'Annullato'
                      : review
                        ? 'Non superato'
                        : 'In attesa'}
              </span>
              <span className="mono muted">
                {pending ? 'T' + pending.attempt : review ? 'T' + review.attempt : '—'}
              </span>
            </div>
          )
        })}
      </div>
      <p>
        T = tentativo · Limiti del piano{' '}
        {plan.seed.limits
          ? '· ' +
            plan.seed.limits.concurrency +
            ' worker · ' +
            plan.seed.limits.turns +
            ' turni · ' +
            plan.seed.limits.durationMs +
            ' ms'
          : 'non registrati'}
      </p>
      {!plan.seed.runtime && (reserved || plan.status === 'approved') && (
        <p>
          Verifica la prenotazione prima di proseguire. Per riconciliare usa il comando{' '}
          <code>plan</code> sullo stesso host.
        </p>
      )}
      {plan.paused &&
        (reserved || plan.status === 'running' || plan.status === 'awaiting_approval') && (
          <p>Usa la CLI per riprendere il piano. Le decisioni sono sospese.</p>
        )}
      {plan.integratedSha && (
        <p>
          SHA integrato <code>{plan.integratedSha}</code>
        </p>
      )}
      {plan.candidate && (
        <p>
          Test sui totali superati · Revisione indipendente{' '}
          {plan.candidate.pass ? 'favorevole' : 'contraria'} · <code>{plan.candidate.sha}</code>
        </p>
      )}
    </>
  )
}

function Reviews({ plan }: { plan: BrowserPlan }) {
  const first = plan.reviews.find((r) => r.task === 'net' && r.attempt === 1)?.turn
  const second = plan.reviews.find((r) => r.task === 'tax' && r.attempt === 1)?.turn
  return (
    <>
      <p>Modifiche ai file per tentativo · SHA verificati nel registro</p>
      {!plan.reviews.length && <p>Nessun test registrato.</p>}
      {first && second && (
        <p>
          Sovrapposizione dei turni produttori{' '}
          {Math.max(
            0,
            Math.min(first.completedAt, second.completedAt) -
              Math.max(first.startedAt, second.startedAt),
          ).toLocaleString('it-IT')}{' '}
          ms
        </p>
      )}
      {plan.reviews.map((r) => (
        <div className="evidence" key={r.sha}>
          <div className="between">
            <b>
              {r.task} · Tentativo {r.attempt}
            </b>
            <span className={r.scope.pass && r.arithmetic.pass ? 'positive' : 'warning'}>
              Perimetro {r.scope.pass ? 'ok' : 'fallito'} · Calcolo{' '}
              {r.arithmetic.pass ? 'ok' : 'fallito'}
            </span>
          </div>
          <code>{r.sha}</code>
          {r.turn && (
            <p>
              Thread <code>{r.turn.threadId}</code> · Run <code>{r.turn.runId}</code>
              <br />
              SHA di partenza <code>{r.turn.inputSha}</code>
            </p>
          )}
          {r.change ? (
            <pre>
              {r.change.file}.txt{' '}
              {r.unchanged ? (
                'Invariato'
              ) : (
                <>
                  {r.change.before && <span className="warning">−{r.change.before} </span>}
                  <span className="positive">+{r.change.after}</span>
                </>
              )}
            </pre>
          ) : (
            <p>Diff non disponibile</p>
          )}
        </div>
      ))}
      {plan.candidate && (
        <div className="evidence">
          <div className="between">
            <b>Revisione del candidato</b>
            <span className={plan.candidate.pass ? 'positive' : 'warning'}>
              {plan.candidate.pass ? 'Favorevole' : 'Contraria'}
            </span>
          </div>
          <code>{plan.candidate.sha}</code>
          <p>
            Thread <code>{plan.candidate.turn.threadId}</code> · Run{' '}
            <code>{plan.candidate.turn.runId}</code>
          </p>
        </div>
      )}
    </>
  )
}

function Atlas({ task }: { task: BrowserTask }) {
  const { review } = task
  const last = task.events.at(-1)
  return (
    <>
      {review ? (
        <>
          <div className="between">
            <b>evidence.txt</b>
            <span className="positive">Test superato alla revisione</span>
          </div>
          <pre className="positive">{review.diff.split('\n').slice(3).join('\n').trimEnd()}</pre>
          <p>SHA-256 del diff</p>
          <code>{review.gate.diffHash}</code>
          {last?.status === 'awaiting_approval' && (
            <p>
              Registro locale · Rischio basso · Scadenza{' '}
              {new Date(review.gate.expiresAt).toLocaleString('it-IT')}
            </p>
          )}
        </>
      ) : last?.status === 'failed' ? (
        <p>{taskLabel(last)}. Nessuna evidenza approvabile. Consulta il registro del task.</p>
      ) : (
        <p>
          Il task aggiunge una riga a evidence.txt in un worktree isolato. Segui i test e controlla
          il diff prima della decisione.
        </p>
      )}
      <Button asChild variant="accent">
        <a href="/task">
          Apri task Atlas <ArrowUpRight />
        </a>
      </Button>
    </>
  )
}

function Metrics({ events, plan }: { events: { at: number }[]; plan: Dashboard['plan'] }) {
  const first = events[0]
  const last = events.at(-1)
  return (
    <dl className="metrics">
      <div>
        <dt>Eventi SQLite</dt>
        <dd>{plan?.log.at(-1)?.sequence ?? events.length}</dd>
      </div>
      <div>
        <dt>Tra primo e ultimo evento</dt>
        <dd>
          {first && last && events.length > 1
            ? (last.at - (plan?.seed.at ?? first.at)).toLocaleString('it-IT') + ' ms'
            : '—'}
        </dd>
      </div>
      {plan && (
        <div>
          <dt>Turni prenotati</dt>
          <dd>{plan.turns}</dd>
        </div>
      )}
    </dl>
  )
}

const wrappedHeader = matchMedia('(max-width: 940px)')
function watchHeader(update: () => void) {
  wrappedHeader.addEventListener('change', update)
  return () => wrappedHeader.removeEventListener('change', update)
}
const sections = ['Piano', 'Diff e test', 'Log'] as const
const titles = { atlas: 'Prova di esecuzione', invoice: 'Calcolo della fattura' }
type Selection = keyof typeof titles
export default function Beta() {
  const { data, now, state, refresh, decide, runPlanCommand, notice, minutesCommand } =
    useDashboard()
  const [requested, showProjects] = useState(location.hash === '#projects')
  const projects = !!data?.projectsEnabled && (requested || !!data.pilot)
  function navigate(next: boolean) {
    showProjects(next)
    history.replaceState(null, '', next ? '#projects' : location.pathname)
  }
  const [compact, setCompact] = useState(false)
  const reopen = state === 'expired' || state === 'unknown'
  const wrapped = useSyncExternalStore(watchHeader, () => wrappedHeader.matches)
  const tools = (
    <div key="brand-tools" className="actions brand-tools">
      {!data?.pilot && (
        <a href="/app">
          Demo <ArrowUpRight />
        </a>
      )}
      <ThemeSwitch />
    </div>
  )
  const controls = (
    <div className="actions board-controls">
      <span role="status" className={state === 'online' ? 'positive' : 'warning'}>
        {projects && state === 'online' ? 'Servizio connesso' : connection[state]}
      </span>
      {(!projects || reopen) && (
        <Button
          variant="outline"
          aria-label={reopen ? 'Riapri sessione' : 'Aggiorna'}
          size={reopen ? 'default' : 'icon'}
          disabled={state === 'sending'}
          onClick={refresh}
        >
          {reopen ? 'Riapri sessione' : <RefreshCw />}
        </Button>
      )}
      <Button
        variant="outline"
        size="icon"
        aria-label="Vista compatta"
        title="Vista compatta"
        aria-pressed={compact}
        onClick={() => setCompact((c) => !c)}
      >
        <Rows3 />
      </Button>
    </div>
  )
  return (
    <div className="beta" data-compact={compact} data-projects={projects}>
      <header>
        <div className="beta-frame between">
          <Brand />
          {wrapped && tools}
          {data?.projectsEnabled && !data.pilot && (
            <nav aria-label="Dashboard locale" className="board-nav">
              <button type="button" aria-pressed={projects} onClick={() => navigate(true)}>
                <FolderGit2 />
                Progetti Git
              </button>
              <button type="button" aria-pressed={!projects} onClick={() => navigate(false)}>
                <Boxes />
                Fixture
              </button>
            </nav>
          )}
          {projects && controls}
          {!wrapped && tools}
        </div>
      </header>
      <main id="main" className="beta-frame" tabIndex={-1}>
        {projects ? (
          <h1 className="sr-only">Progetti Git · Dashboard locale</h1>
        ) : (
          <div className="between heading">
            <div>
              <div className="eyebrow">
                <Activity /> Beta locale · Fixture sintetiche
              </div>
              <h1>Attività locali</h1>
            </div>
            {controls}
          </div>
        )}
        {notice && (
          <p role="alert" className="warning mb-4">
            {notice}
          </p>
        )}
        {projects ? (
          <Suspense
            fallback={
              <p className="loading" role="status">
                Caricamento progetti…
              </p>
            }
          >
            <Projects online={state === 'online'} pilot={!!data?.pilot} />
          </Suspense>
        ) : (
          <>
            {data?.minutes && (
              <Minutes
                view={data.minutes}
                send={minutesCommand}
                online={state === 'online'}
                now={now}
              />
            )}
            {!data ? (
              <p className="loading">
                {state === 'loading'
                  ? 'Lettura di task e piano…'
                  : 'Registro non disponibile. Verifica il servizio locale e aggiorna.'}
              </p>
            ) : (
              <Board
                data={data}
                now={now}
                state={state}
                decide={decide}
                runPlanCommand={runPlanCommand}
              />
            )}
          </>
        )}
        <footer className="between">
          <p>
            {data?.planner
              ? 'Dashboard locale · Codex per progetti di prova'
              : 'Solo su questo computer · Nessun provider esterno'}
          </p>
          <a href="/workspace">
            Archivio fixture M1 <ArrowUpRight />
          </a>
        </footer>
      </main>
    </div>
  )
}

function Board({
  data,
  now,
  state,
  decide,
  runPlanCommand,
}: Pick<ReturnType<typeof useDashboard>, 'now' | 'state' | 'decide' | 'runPlanCommand'> & {
  data: Dashboard
}) {
  const result = useRef<HTMLSpanElement>(null)
  function runPlan() {
    result.current?.focus()
    runPlanCommand(data.plan ? 'reconcile' : 'start')
  }
  const inboxButton = useRef<HTMLButtonElement>(null)
  const rowRef = useCallback((row: HTMLButtonElement | null) => {
    if (!row) return
    return () => {
      if (document.activeElement === row) inboxButton.current?.focus()
    }
  }, [])
  const [selected, setPicked] = useState<Selection>(() => {
    if (location.hash === '#atlas') return 'atlas'
    if (location.hash === '#invoice') return 'invoice'
    return (data.planner || data.plan) && data.task.events.at(-1)?.status !== 'awaiting_approval'
      ? 'invoice'
      : 'atlas'
  })
  const [section, setSection] = useState<(typeof sections)[number]>('Piano')
  const [inbox, setInbox] = useState(false)
  const task = data.task
  const last = task?.events.at(-1)
  const plan = data.plan
  const waiting = last?.status === 'awaiting_approval'
  const requested = plan?.status === 'awaiting_approval'
  const rows = [
    {
      id: 'atlas',
      icon: FileDiff,
      name: 'Atlas Toy',
      waiting,
      status:
        waiting && task?.review && task.review.gate.expiresAt <= now
          ? 'Decisione scaduta'
          : last
            ? taskLabel(last)
            : 'Da registrare',
    },
    {
      id: 'invoice',
      icon: GitFork,
      name: 'Invoice Toy',
      waiting: requested,
      status: planStatus(plan, now),
    },
  ] as const
  const requests = rows.filter((r) => r.waiting)
  const active = selected === 'invoice' ? rows[1] : rows[0]
  const invoice = active.id === 'invoice'
  const events = (invoice ? plan?.log : task?.events) ?? []
  function choose(id: Selection) {
    setPicked(id)
    setSection('Piano')
    history.replaceState(null, '', '#' + id)
  }
  return (
    <div className="board">
      <aside aria-label="Attività">
        <div className="filters">
          <button type="button" aria-pressed={!inbox} onClick={() => setInbox(false)}>
            <ListOrdered /> Coda <span>{rows.length}</span>
          </button>
          <button
            type="button"
            ref={inboxButton}
            aria-pressed={inbox}
            onClick={() => {
              setInbox(true)
              if (requests[0]) choose(requests.find((r) => r.id === selected)?.id ?? requests[0].id)
            }}
          >
            <Inbox /> Inbox <span>{requests.length}</span>
          </button>
        </div>
        {(inbox ? requests : rows).map((r) => (
          <button
            type="button"
            ref={rowRef}
            className="queue-row"
            key={r.id}
            aria-pressed={r.id === selected}
            onClick={() => choose(r.id)}
          >
            <span className="mono">
              <r.icon />
              {r.name}
            </span>
            <b>
              {titles[r.id]}
              <ChevronRight />
            </b>
            <span className={r.waiting ? 'warning' : 'muted'}>{r.status}</span>
          </button>
        ))}
        {inbox && !requests.length && (
          <p className="empty">
            Nessuna richiesta aperta. Torna alla coda per vedere tutte le attività.
          </p>
        )}
      </aside>
      <section aria-labelledby="selected" className="inspector">
        <div className="between">
          <span className="mono muted">
            {active.name} /{' '}
            {invoice ? (data.planner ? 'T3 Code / Codex' : 'Worker locali') : 'Peer sintetico'}
          </span>
          <span
            ref={result}
            tabIndex={-1}
            aria-live="polite"
            className={active.waiting ? 'warning' : 'muted'}
          >
            {invoice && ['sending', 'unknown', 'expired'].includes(state)
              ? connection[state]
              : active.status}
          </span>
        </div>
        <h2 id="selected">{titles[selected]}</h2>
        <Metrics events={events} plan={invoice ? plan : null} />
        <div className="sections">
          {sections.map((s, i) => {
            if (!invoice && i === 0) return null
            const Icon = [PanelsTopLeft, FileDiff, Terminal][i] ?? Terminal
            return (
              <button
                type="button"
                key={s}
                aria-pressed={section === s || (!invoice && i === 1 && section === 'Piano')}
                onClick={() => {
                  setSection(s)
                }}
              >
                <Icon />
                {s}
              </button>
            )
          })}
        </div>
        <div className="content">
          {section === 'Log' ? (
            <ActivityLog events={events} />
          ) : !invoice ? (
            <Atlas task={data.task} />
          ) : !plan ? (
            <>
              <p>Il piano calcola e verifica una fattura nel repository sintetico Invoice Toy.</p>
              <Button variant="accent" disabled={state !== 'online'} onClick={runPlan}>
                {data.planner ? 'Avvia piano con Codex' : 'Avvia piano sintetico'}
              </Button>
            </>
          ) : section === 'Piano' ? (
            <>
              <Modules plan={plan} />
              {data.planner && ['running', 'reserved'].includes(plan.status) && (
                <Button
                  variant="outline"
                  disabled={state !== 'online'}
                  onClick={() => {
                    result.current?.focus()
                    runPlanCommand('cancel')
                  }}
                >
                  Annulla piano
                </Button>
              )}
              {data.planner &&
                plan.hold &&
                ['reserved', 'running', 'cancelling'].includes(plan.status) && (
                  <Button variant="outline" disabled={state !== 'online'} onClick={runPlan}>
                    Riconcilia piano
                  </Button>
                )}
            </>
          ) : (
            <Reviews plan={plan} />
          )}
        </div>
        {invoice && plan && (
          <PlanReview
            result={result}
            plan={plan}
            now={now}
            online={state === 'online'}
            decide={decide}
          />
        )}
      </section>
    </div>
  )
}
