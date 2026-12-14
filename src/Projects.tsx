import { RestoreHistory } from './RestoreHistory'
import { Work, workStates } from './Work'
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type FormEvent } from 'react'
import {
  FolderGit2,
  GitBranch,
  Plus,
  RefreshCw,
  History,
  Settings2,
  ChevronRight,
  BookOpen,
  ClipboardList,
  GitPullRequest,
  CircleCheck,
  CircleAlert,
  GitCommitHorizontal,
  Terminal,
  ChevronDown,
} from 'lucide-react'
import {
  IntakeCommand,
  ProjectList,
  ProjectView,
  Registration,
  RegistryEntry,
  profileCommands,
  pilotRequests,
  workLimits,
  type IntakeRun,
} from '@forgecrade/contracts'
import { Button } from './components/ui/button'
import './projects.css'

function moveTo(id: string) {
  const target = document.getElementById(id)
  target?.focus({ preventScroll: true })
  target?.scrollIntoView({ block: 'nearest', behavior: 'instant' })
}
const endpoint = '/api/beta/projects'
const selected = 'forgecrade.project.v1'
const statuses = {
  workflow: 'Piano di sviluppo',
  ready: 'Richiesta pronta',
  needs_input: 'Serve un chiarimento',
  checking: 'Controllo in corso',
  planning: 'Planner in lettura',
  passed: 'Controllo base superato',
  failed: 'Controllo fallito',
  interrupted: 'Controllo interrotto',
  unavailable: 'Avvio del runner non riuscito',
  superseded: 'Profilo sostituito',
}
function runLabel(run: IntakeRun) {
  if (run.plannerPersisting) return 'Salvataggio in attesa'
  if (run.previewBlocked) return 'Avvio sospeso'
  if (run.workflow) return workStates[run.workflow.status]
  return statuses[run.status]
}
const priorities = { low: 'Bassa', normal: 'Normale', high: 'Alta' }
const events = {
  compose: 'Proposta valutata',
  cancelPlanner: 'Tentativo annullato',
  suggest: 'Tentativo del planner riservato',
  suggested: 'Esito del planner',
  launch: 'Piano autorizzato',
  pause: 'Piano sospeso',
  decide: 'Decisione registrata',
  step: 'Avanzamento del piano',
  register: 'Progetto registrato',
  configure: 'Profilo configurato',
  reset: 'Profilo ripristinato',
  start: 'Richiesta avviata',
  clarify: 'Chiarimento ricevuto',
  authorize: 'Controllo autorizzato',
  result: 'Esito registrato',
}
const errors = {
  registration_failed:
    'Verifica il nome, la root autorizzata, i branch locali e le registrazioni esistenti.',
  project_unavailable: 'Progetto non disponibile. Verifica la directory registrata.',
  check_state: 'Stato o file del profilo non disponibili. Rileggi il progetto prima di procedere.',
  session_required: 'Sessione scaduta. Ricarica la pagina.',
  unknown: 'Esito non confermato. Rileggi lo stato prima di procedere.',
}
type ProjectIssue = keyof typeof errors
class ProjectFailure extends Error {
  constructor(readonly code: ProjectIssue) {
    super(errors[code])
  }
}
async function request(
  path: string,
  signal: AbortSignal,
  body?: Registration | IntakeCommand,
): Promise<unknown> {
  const response = await fetch(endpoint + path, {
    signal: AbortSignal.any([signal, AbortSignal.timeout(12000)]),
    ...(body && {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Forgecrade': 'projects-v1' },
      body: JSON.stringify(body),
    }),
  })
  const result: unknown = await response.json()
  if (!response.ok) {
    const code = result && typeof result === 'object' && 'code' in result ? result.code : null
    throw new ProjectFailure(
      typeof code === 'string' && Object.hasOwn(errors, code) ? (code as ProjectIssue) : 'unknown',
    )
  }
  return result
}
function values(event: FormEvent<HTMLFormElement>) {
  event.preventDefault()
  return Object.fromEntries(new FormData(event.currentTarget))
}
export default function Projects({ online, pilot = false }: { online: boolean; pilot?: boolean }) {
  const [expanded, setExpanded] = useState(false)
  const [list, setList] = useState<ProjectList>()
  const [project, setProject] = useState<ProjectView>()
  const [wanted, setWanted] = useState<string>()
  const [operation, setOperation] = useState('')
  const busy = !!operation
  const [error, setError] = useState<ProjectIssue>()
  const connection = useRef<symbol | null>(null)
  const [needsRegistry, setNeedsRegistry] = useState(!online)
  useLayoutEffect(() => {
    connection.current = online ? Symbol() : null
    if (!online) setNeedsRegistry(true)
  }, [online])
  const [folderError, setFolderError] = useState(false)
  const [notice, setNotice] = useState('')
  const pending = useRef<AbortController | null>(null)
  const focus = useRef<{ from: Element | null; target: string } | null>(null)
  useLayoutEffect(() => {
    const next = focus.current
    if (busy || !next) return
    focus.current = null
    if (document.activeElement !== document.body && document.activeElement !== next.from) return
    moveTo(error ? 'projects-error' : next.target)
  }, [busy, error])
  const load = useCallback(
    async (id?: string, cmd?: IntakeCommand | Registration, background = false) => {
      const generation = connection.current
      if (!generation || (background && pending.current)) return false
      pending.current?.abort()
      const controller = new AbortController()
      pending.current = controller
      const signal = controller.signal
      const stale = () => signal.aborted || generation !== connection.current
      if (!background) {
        if (cmd || id || document.activeElement?.closest('.projects')) {
          const action = cmd && 'action' in cmd ? cmd.action : undefined
          const target = !action
            ? cmd || id
              ? 'project-name'
              : 'repositories'
            : action === 'configure' || action === 'reset'
              ? 'profile-state'
              : action === 'launch' || action === 'pause' || action === 'decide'
                ? 'work-state'
                : 'run-state'
          focus.current = { from: document.activeElement, target }
        }
        setOperation(
          !cmd
            ? 'Lettura del registro…'
            : !('action' in cmd)
              ? 'Registrazione del progetto…'
              : cmd.action === 'decide'
                ? 'Invio della decisione sul candidato…'
                : cmd.action === 'launch'
                  ? 'Avvio del piano…'
                  : 'Registrazione in corso…',
        )
        setError(undefined)
        setNotice('')
      }
      try {
        let target = id
        if (cmd && !('action' in cmd)) {
          const entry = RegistryEntry.parse(await request('', signal, cmd))
          if (stale()) return false
          target = entry.id
        }
        if (!id) {
          const catalog = ProjectList.parse(await request('', signal))
          if (stale()) return false
          setList(catalog)
          // Only a fresh catalog read can reconcile a connection loss.
          if (!cmd) setNeedsRegistry(false)
          target ??=
            catalog.projects.find((p) => p.id === sessionStorage.getItem(selected))?.id ??
            catalog.projects[0]?.id
        }
        if (target) {
          if (stale()) return false
          sessionStorage.setItem(selected, target)
          setWanted(target)
          setProject((current) => (current?.id === target ? current : undefined))
          const action = cmd && 'action' in cmd ? cmd : undefined
          const view = ProjectView.parse(await request('/' + target, signal, action))
          if (stale()) return false
          if (view.id !== target) throw new ProjectFailure('project_unavailable')
          setProject(view)
          if (!background) {
            setNotice(
              (action ? events[action.action] : cmd ? 'Progetto registrato' : 'Progetto aperto') +
                ' · ' +
                view.name,
            )
          }
        } else setProject(undefined)
        return true
      } catch (err) {
        if (!stale()) {
          const code = err instanceof ProjectFailure ? err.code : 'unknown'
          if (code === 'project_unavailable') setProject(undefined)
          setError(code)
        }
        return false
      } finally {
        if (pending.current === controller) {
          pending.current = null
          setOperation('')
        }
      }
    },
    [],
  )
  useEffect(() => {
    void load()
    return () => pending.current?.abort()
  }, [load])
  const staleRegistry = !online || needsRegistry
  const checking = project?.runs.some(
    (run) =>
      run.status === 'checking' ||
      run.status === 'planning' ||
      run.workflow?.status === 'running' ||
      run.workflow?.status === 'approved',
  )
  const gated = project?.runs.some((run) => run.workflow?.status === 'gate')
  useEffect(() => {
    if (staleRegistry || (!checking && !gated) || !project || error || busy) return
    const timer = setTimeout(() => void load(project.id, undefined, true), checking ? 800 : 5000)
    return () => clearTimeout(timer)
  }, [staleRegistry, checking, gated, busy, project, error, load])
  const disabled = staleRegistry || busy || !!error
  // A missing checkout or an invalid folder must not lock the entire registry.
  const registryDisabled =
    busy ||
    !list ||
    staleRegistry ||
    (!!error && error !== 'project_unavailable' && error !== 'registration_failed')
  async function add(event: FormEvent<HTMLFormElement>) {
    if (registryDisabled) {
      event.preventDefault()
      return
    }
    const form = event.currentTarget
    const parsed = Registration.safeParse({
      ...values(event),
      key: crypto.randomUUID(),
      root: list?.root,
    })
    if (!parsed.success) {
      setFolderError(true)
      moveTo('repo-folder')
      return
    }
    setFolderError(false)
    if (await load(undefined, parsed.data)) form.reset()
  }
  return (
    <section className="projects" aria-label="Progetti Git">
      {pilot && (
        <p className="project-notice mb-4">
          <strong>Pilot offline</strong>{' '}
          <span>
            Progetto Pilot · Branch pilot-base ·{' '}
            {project
              ? project.runs.length + ' / ' + pilotRequests + ' richieste'
              : 'Massimo ' + pilotRequests + ' richieste'}{' '}
            {project && project.runs.length >= pilotRequests && '· Limite raggiunto '}·{' '}
            {workLimits.workers} worker al massimo · Nessun provider esterno
          </span>
        </p>
      )}
      {(error || staleRegistry) && (
        <div role="alert" id="projects-error" tabIndex={-1} className="project-alert between">
          <span>
            {error && errors[error]}{' '}
            {staleRegistry &&
              (online
                ? 'Rileggi il registro prima di procedere.'
                : 'Dati non aggiornati. Rileggi lo stato alla riconnessione.')}
          </span>
          <Button
            size="sm"
            variant="outline"
            disabled={busy || !online}
            onClick={() => void load()}
          >
            Rileggi lo stato
          </Button>
        </div>
      )}
      {busy && project && (
        <div aria-hidden="true" className="pending-operation">
          {operation}
        </div>
      )}
      <div className="project-grid" data-selected={!!project}>
        <aside aria-label="Repository locali" className="repo-rail">
          <div className="between">
            <h2 id="repositories" tabIndex={-1}>
              <span className="repo-label">Repository</span>
              {project && (
                <Button
                  variant="ghost"
                  className="repo-toggle"
                  aria-expanded={expanded}
                  aria-controls="repo-options"
                  onClick={() => setExpanded(!expanded)}
                >
                  Repository locali <ChevronDown />
                </Button>
              )}
              <span className="mono">{list?.projects.length ?? '–'}</span>
            </h2>
            <Button
              variant="ghost"
              aria-label="Rileggi progetti"
              title="Rileggi progetti"
              size="icon"
              disabled={busy || !online}
              onClick={() => void load()}
            >
              <RefreshCw />
            </Button>
          </div>
          <div id="repo-options">
            <div className="repo-list">
              {list?.projects.map((item) => (
                <Button
                  key={item.id}
                  variant="ghost"
                  aria-pressed={item.id === wanted}
                  disabled={busy || staleRegistry}
                  onClick={() => void load(item.id)}
                >
                  <FolderGit2 />
                  {item.name}
                  {item.id === wanted && <ChevronRight />}
                </Button>
              ))}
              {list && !list.projects.length && (
                <p className="muted">Nessun repository registrato.</p>
              )}
            </div>

            {(!pilot || !list?.projects.length) && (
              <form onSubmit={add}>
                <label>
                  Cartella Git
                  <input
                    id="repo-folder"
                    readOnly={pilot}
                    defaultValue={pilot ? 'Pilot' : ''}
                    aria-invalid={folderError}
                    aria-describedby="repo-hint"
                    onChange={() => setFolderError(false)}
                    name="name"
                    disabled={registryDisabled}
                    placeholder="nome-repository"
                    required
                    maxLength={80}
                  />
                </label>
                <small id="repo-hint">
                  {folderError ? (
                    <span className="warning" role="alert">
                      Inserisci il nome di una sottocartella diretta, senza percorso.
                    </span>
                  ) : pilot ? (
                    'Cartella di prova preconfigurata. Nessun remoto.'
                  ) : (
                    'Nome della cartella nella root autorizzata all’avvio.'
                  )}
                </small>
                <Button variant="outline" disabled={registryDisabled}>
                  <Plus /> Registra progetto
                </Button>
              </form>
            )}
            <RestoreHistory disabled={registryDisabled} pilot={pilot} />
          </div>
          <p role="status" className="project-notice">
            {operation || notice}
          </p>
        </aside>
        {project ? (
          <Project
            key={project.id}
            pilot={pilot}
            data={project}
            disabled={disabled}
            send={(cmd) => (disabled ? Promise.resolve(false) : load(project.id, cmd))}
          />
        ) : busy || (!list && !error && !staleRegistry) ? (
          <div className="project-welcome">
            <p>Apertura in corso…</p>
          </div>
        ) : wanted || error || staleRegistry ? (
          <div className="project-welcome">
            <CircleAlert />
            <h2>{list?.projects.find((p) => p.id === wanted)?.name ?? 'Registro locale'}</h2>
            <p>Progetto non disponibile. Usa Rileggi progetti per riprovare.</p>
          </div>
        ) : (
          <div className="project-welcome">
            <div className="eyebrow">
              <FolderGit2 />
              Progetti Git · locale
            </div>
            <h2>{pilot ? 'Registra Pilot' : 'Registra un progetto'}</h2>
            <p>
              {pilot
                ? 'La cartella è già pronta. Premi Registra progetto, poi scegli il profilo di test.'
                : 'Inizia da una cartella Git di prova nella root autorizzata, con almeno un branch locale. Usa dati sintetici e repository senza remoti.'}
            </p>
            <ol>
              <li>
                <GitBranch />
                <div>
                  <b>Scegli una base</b>
                  <p>Il commit del branch resta fissato per tutta la richiesta.</p>
                </div>
              </li>
              <li>
                <ClipboardList />
                <div>
                  <b>Descrivi il risultato</b>
                  <p>Indica i criteri e verifica il piano prima di autorizzare il lavoro.</p>
                </div>
              </li>
              <li>
                <GitPullRequest />
                <div>
                  <b>Decidi sulla consegna</b>
                  <p>
                    Controlla diff e test. L’integrazione crea una ref locale e lascia intatto il
                    checkout.
                  </p>
                </div>
              </li>
            </ol>
            {!pilot && (
              <Button variant="accent" onClick={() => moveTo('repo-folder')}>
                Scegli cartella Git <ChevronRight />
              </Button>
            )}
          </div>
        )}
      </div>
    </section>
  )
}

type Send = (cmd: IntakeCommand) => Promise<boolean>
function Project({
  data,
  disabled,
  send,
  pilot,
}: {
  data: ProjectView
  disabled: boolean
  send: Send
  pilot: boolean
}) {
  const [id, setId] = useState<string | null>(data.runs[0]?.id ?? null)
  const run = data.runs.find((r) => r.id === id)
  const [draft, setDraft] = useState<string | null>(null)
  const proposed = draft ?? data.profile
  const [branch, setBranch] = useState(
    data.branches.find((b) => b.branch === 'main')?.branch ?? data.branches[0]?.branch ?? '',
  )
  const base = data.branches.find((b) => b.branch === branch)
  const scope = () => ({ project: data.id, version: data.version, key: crypto.randomUUID() })
  const [invalid, setInvalid] = useState('')
  const running = data.runs.some(
    (r) =>
      r.status === 'checking' ||
      r.status === 'planning' ||
      (r.workflow && ['running', 'gate', 'approved'].includes(r.workflow.status)),
  )
  async function start(event: FormEvent<HTMLFormElement>) {
    const fields = values(event)
    const command = IntakeCommand.safeParse({
      ...scope(),
      action: 'start',
      ...fields,
      seconds: Number(fields.seconds),
      sha: base?.sha,
      profile: data.profile,
    })
    if (!command.success) {
      setInvalid('Verifica il branch e inserisci una richiesta non vuota.')
      return
    }
    setInvalid('')
    // Keep the intended run selected even when the acknowledgement is lost.
    setId(command.data.key)
    await send(command.data)
  }
  const profilePanel = (
    <section className="project-profile" aria-label="Configurazione">
      <h3 id="profile-state" tabIndex={-1}>
        <Settings2 />
        Configurazione
      </h3>
      <form
        key={data.profile}
        onSubmit={async (event) => {
          const fields = values(event)
          if (
            await send(
              IntakeCommand.parse({ ...scope(), action: 'configure', profile: fields.profile }),
            )
          )
            setDraft(null)
        }}
      >
        <label>
          Profilo di verifica
          <select
            name="profile"
            value={proposed}
            disabled={disabled || running}
            onChange={(e) => setDraft(e.target.value === data.profile ? null : e.target.value)}
          >
            {Object.entries(profileCommands)
              .filter(([id]) => !pilot || id !== 'build')
              .map(([v, label]) => (
                <option key={v} value={v}>
                  {label}
                </option>
              ))}
          </select>
        </label>
        <Button variant="outline" disabled={disabled || running || proposed === data.profile}>
          Salva profilo
        </Button>
      </form>
      <small>
        Attivo · {profileCommands[data.profile]}. Cambiare profilo chiude le richieste in attesa.
        Ogni comando richiede un’autorizzazione separata.
      </small>
      {running && (
        <small>
          La configurazione resta bloccata durante i controlli, il piano e la decisione.
        </small>
      )}
      <details>
        <summary>Ripristino del profilo</summary>
        <p>
          Disattiva i comandi e chiude le richieste in attesa solo per {data.name}. Lo storico resta
          disponibile.
        </p>
        <Button
          variant="outline"
          disabled={disabled || running}
          onClick={async () => {
            if (await send({ ...scope(), action: 'reset' })) setDraft(null)
          }}
        >
          Ripristina solo {data.name}
        </Button>
      </details>
    </section>
  )
  const goToRequest = useRef(false)
  useLayoutEffect(() => {
    if (!run && goToRequest.current) {
      goToRequest.current = false
      moveTo('request-input')
    }
  }, [run])
  return (
    <div className="project-main" data-editor={!run}>
      <div className="project-title between">
        <div>
          <div className="eyebrow">
            <FolderGit2 />
            Progetto locale
          </div>
          <h2 id="project-name" tabIndex={-1}>
            {data.name}
          </h2>
        </div>
        <div className="actions project-tools">
          {data.runs.length > 0 && (
            <label className="request-history">
              <History />
              <span className="sr-only">Storico richieste</span>
              <select
                value={run?.id ?? ''}
                disabled={disabled}
                onChange={(event) => {
                  setId(event.target.value || null)
                  setInvalid('')
                }}
              >
                <option value="">Nuova richiesta</option>
                {data.runs.map((r) => (
                  <option key={r.id} value={r.id}>
                    {r.id.slice(0, 8)} · {runLabel(r)}
                  </option>
                ))}
              </select>
            </label>
          )}

          {run && (
            <Button
              variant="outline"
              size="icon"
              title="Configurazione"
              className="config-jump"
              aria-label="Configurazione"
              onClick={() => moveTo('profile-state')}
            >
              <Settings2 />
            </Button>
          )}
          {run && (
            <Button
              variant="outline"
              className="request-jump"
              title="Nuova richiesta"
              disabled={disabled}
              onClick={() => {
                goToRequest.current = true
                setId(null)
                setInvalid('')
              }}
            >
              <Plus />
              <span>Nuova richiesta</span>
            </Button>
          )}
        </div>
      </div>
      {!run && profilePanel}
      {run && proposed !== data.profile && (
        <p className="project-alert">
          Profilo modificato e non salvato.{' '}
          <button type="button" onClick={() => moveTo('profile-state')}>
            Verifica la configurazione
          </button>
        </p>
      )}
      {run && running && !run.workflow && !['checking', 'planning'].includes(run.status) && (
        <p className="project-hint">
          Un’altra richiesta del progetto è in corso o attende una decisione. Controlla lo storico
          richieste.
        </p>
      )}
      {run ? (
        <Run
          key={run.id}
          run={run}
          send={send}
          scope={scope}
          live={!!data.liveWork}
          disabled={
            disabled ||
            (!run.workflow && run.status !== 'planning' && (running || proposed !== data.profile))
          }
        />
      ) : (
        <form className="intake" onSubmit={start}>
          <h3>
            <ClipboardList />
            Nuova richiesta
          </h3>
          <label>
            Branch di base
            <select
              name="branch"
              required
              value={branch}
              onChange={(event) => setBranch(event.target.value)}
            >
              {!base && (
                <option value={branch} disabled>
                  Seleziona un branch disponibile
                </option>
              )}
              {data.branches.map((b) => (
                <option key={b.branch} value={b.branch}>
                  {b.branch}
                </option>
              ))}
            </select>
          </label>
          {base && (
            <small>
              Base · <code>{base.sha}</code>
              {base.node ? ' · Node suggerito dai file nel commit' : ''}
            </small>
          )}
          <label>
            Richiesta originale
            <textarea
              id="request-input"
              placeholder="Descrivi cosa deve cambiare nel progetto"
              name="request"
              required
              maxLength={4000}
              rows={3}
            />
          </label>
          <label>
            Criteri di accettazione
            <textarea
              placeholder="Come verificherai il risultato?"
              name="criteria"
              rows={2}
              maxLength={2000}
            />
          </label>
          <label>
            Domanda bloccante (facoltativa)
            <input name="question" maxLength={2000} />
          </label>
          {data.profile === 'test' && (
            <small>
              Per una proposta dal testo usa la base standard Testo, descrivi in italiano spazi e
              lettere e indica come criterio un solo esempio con virgolette, come{' '}
              <code className="verbatim">{'"  Luna  BLU " → "luna  blu"'}</code>.
            </small>
          )}
          <small>Senza criteri o con una domanda aperta la richiesta attende un chiarimento.</small>
          <div className="project-pair">
            <label>
              Priorità
              <select name="priority" defaultValue="normal">
                {Object.entries(priorities).map(([v, label]) => (
                  <option value={v} key={v}>
                    {label}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Budget per un comando
              <select name="seconds">
                {[5, 10, 15].map((n) => (
                  <option key={n} value={n}>
                    {n} secondi
                  </option>
                ))}
              </select>
            </label>
          </div>
          {invalid && <p role="alert">{invalid}</p>}
          {proposed !== data.profile && (
            <p>Salva il cambio di profilo o seleziona di nuovo quello attivo prima di avviare.</p>
          )}
          <Button
            variant="accent"
            disabled={
              disabled ||
              !base ||
              proposed !== data.profile ||
              (pilot && data.runs.length >= pilotRequests)
            }
          >
            Avvia richiesta
          </Button>
        </form>
      )}
      <details className="project-audit" id="project-audit">
        <summary>
          <BookOpen />
          Registro del progetto ({data.audit.length})
        </summary>
        <ol>
          {data.audit
            .slice()
            .reverse()
            .map((entry) => (
              <li key={entry.version}>
                <time dateTime={new Date(entry.at).toISOString()}>
                  {new Date(entry.at).toLocaleString('it-IT')}
                </time>
                <span>{events[entry.kind]}</span>
                <code>{entry.run?.slice(0, 8) ?? 'Progetto'}</code>
                <span className="muted mono">v{entry.version}</span>
              </li>
            ))}
        </ol>
      </details>
      {run && profilePanel}
    </div>
  )
}
function Run({
  live,
  run,
  scope,
  send,
  disabled,
}: {
  live: boolean
  run: IntakeRun
  scope: () => { project: string; version: number; key: string }
  send: Send
  disabled: boolean
}) {
  const [invalid, setInvalid] = useState(false)
  const profile = run.profile
  return (
    <section className="project-run" aria-label="Dettaglio richiesta">
      <div className="request-summary" data-status={run.status}>
        <div className="between">
          <h3 id="run-state" className="request-state" tabIndex={-1} aria-live="polite">
            <GitCommitHorizontal />
            {run.plannerPersisting ? 'Salvataggio in attesa' : statuses[run.status]}
          </h3>
          <span className="mono muted">
            #{run.id.slice(0, 8)} · {new Date(run.at).toLocaleString('it-IT')}
          </span>
        </div>
        <h4 className="sr-only">Richiesta originale</h4>
        <p className="verbatim request-text">{run.request}</p>
        <p className="verbatim criteria">
          <b>Criteri di accettazione</b> {run.criteria || 'Non indicati all’avvio'}
        </p>
        <div className="actions request-meta">
          <span>
            <GitBranch />
            {run.branch} · {priorities[run.priority]} · {run.seconds} s
          </span>
          <span>
            Base · <code>{run.sha}</code>
          </span>
          <span>
            Profilo · <code>{profileCommands[profile]}</code>
          </span>
        </div>
        {run.question && <p className="verbatim">Domanda originale · {run.question}</p>}
        {run.answers.map((item) => (
          <div key={item.id}>
            <h4>{item.question}</h4>
            <p className="verbatim">{item.answer}</p>
          </div>
        ))}
      </div>
      {run.status === 'ready' && profile === 'intake' && (
        <p className="project-hint">
          Profilo Solo richiesta. Per eseguire controlli, configura un profilo e crea una nuova
          richiesta.
        </p>
      )}
      {run.status === 'superseded' && (
        <p className="project-hint">
          Richiesta chiusa al cambio di profilo. Crea una nuova richiesta per il profilo attivo.
        </p>
      )}
      {run.pending && !run.planning && !run.selection && run.status === 'needs_input' && (
        <form
          key={run.answers.length}
          onSubmit={(event) => {
            const cmd = IntakeCommand.safeParse({
              ...scope(),
              action: 'clarify',
              run: run.id,
              ...values(event),
            })
            setInvalid(!cmd.success)
            if (cmd.success) void send(cmd.data)
          }}
        >
          <label>
            {run.pending}
            <textarea aria-label="Chiarimento" name="answer" required rows={2} maxLength={4000} />
          </label>
          {invalid && <p role="alert">Inserisci una risposta non vuota.</p>}
          <Button disabled={disabled}>Registra chiarimento</Button>
        </form>
      )}
      <Work run={run} live={live} send={send} scope={scope} disabled={disabled} />
      {run.status === 'ready' && !run.planning && !run.selection && profile !== 'intake' && (
        <div className="base-check">
          <h4>
            <Terminal />
            Controllo della base
          </h4>
          <small>
            Verranno eseguiti i file del commit indicato, senza rete e senza modificare il checkout.
            Autorizza solo codice fidato.
          </small>
          <Button
            disabled={disabled}
            onClick={() =>
              void send({ ...scope(), action: 'authorize', run: run.id, profile, sha: run.sha })
            }
          >
            Autorizza ed esegui {profile}
          </Button>
        </div>
      )}
      {run.result && (
        <p className="base-check actions">
          {run.status === 'passed' ? (
            <CircleCheck className="positive" />
          ) : (
            <CircleAlert className="warning" />
          )}
          {run.result.exit < 0
            ? 'Nessun codice di uscita del controllo'
            : 'Exit ' + run.result.exit}{' '}
          · {run.result.durationMs} ms · {run.sha.slice(0, 12)}
        </p>
      )}
    </section>
  )
}
