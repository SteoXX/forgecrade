import { Work } from './Work'
import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import { FolderGit2, GitBranch, Plus, RefreshCw } from 'lucide-react'
import {
  briefs,
  IntakeCommand,
  ProjectList,
  ProjectView,
  Registration,
  RegistryEntry,
  profileCommands,
  type IntakeRun,
} from '@forgecrade/contracts'
import { Button } from './components/ui/button'
import './projects.css'

const endpoint = '/api/beta/projects'
const selected = 'forgecrade.project.v1'
const statuses = {
  workflow: 'Piano di sviluppo',
  ready: 'Richiesta pronta',
  needs_input: 'Serve un chiarimento',
  checking: 'Controllo in corso',
  passed: 'Controllo base superato',
  failed: 'Controllo fallito',
  interrupted: 'Controllo interrotto',
  unavailable: 'Avvio del runner non riuscito',
  superseded: 'Profilo sostituito',
}
const priorities = { low: 'Bassa', normal: 'Normale', high: 'Alta' }
const events = {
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
const errors: Record<string, string> = {
  registration_failed:
    'Verifica il nome, la root autorizzata, i branch locali e le registrazioni esistenti.',
  project_unavailable: 'Progetto non disponibile. Verifica la directory registrata.',
  check_state: 'Stato o file del profilo non disponibili. Rileggi il progetto prima di procedere.',
  session_required: 'Sessione scaduta. Ricarica la pagina.',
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
    throw new Error(
      (typeof code === 'string' && errors[code]) ||
        'Richiesta non valida. Controlla i campi e aggiorna.',
    )
  }
  return result
}
function values(event: FormEvent<HTMLFormElement>) {
  event.preventDefault()
  return Object.fromEntries(new FormData(event.currentTarget))
}
export default function Projects() {
  const [list, setList] = useState<ProjectList>()
  const [project, setProject] = useState<ProjectView>()
  const [wanted, setWanted] = useState<string>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const pending = useRef<AbortController | null>(null)
  const status = useRef<HTMLParagraphElement>(null)
  const load = useCallback(
    async (id?: string, cmd?: IntakeCommand | Registration, background = false) => {
      if (background && pending.current) return false
      pending.current?.abort()
      const controller = new AbortController()
      pending.current = controller
      const signal = controller.signal
      if (!background) {
        setBusy(true)
        setError('')
        setNotice('')
      }
      try {
        let target = id
        if (cmd && !('action' in cmd)) {
          const entry = RegistryEntry.parse(await request('', signal, cmd))
          target = entry.id
        }
        if (!id) {
          const catalog = ProjectList.parse(await request('', signal))
          if (signal.aborted) return false
          setList(catalog)
          target ??=
            catalog.projects.find((p) => p.id === sessionStorage.getItem(selected))?.id ??
            catalog.projects[0]?.id
        }
        if (target) {
          if (signal.aborted) return false
          sessionStorage.setItem(selected, target)
          setWanted(target)
          setProject((current) => (current?.id === target ? current : undefined))
          const action = cmd && 'action' in cmd ? cmd : undefined
          const view = ProjectView.parse(await request('/' + target, signal, action))
          if (signal.aborted || view.id !== target) return false
          setProject(view)
          if (!background) {
            setNotice(
              (action ? events[action.action] : cmd ? 'Progetto registrato' : 'Progetto aperto') +
                ' · ' +
                view.name,
            )
            if (cmd || id) status.current?.focus()
          }
        } else setProject(undefined)
        return true
      } catch (err) {
        if (!signal.aborted && err instanceof Error && err.message === errors.project_unavailable)
          setProject(undefined)
        if (!signal.aborted)
          setError(
            err instanceof Error && Object.values(errors).includes(err.message)
              ? err.message
              : 'Esito non confermato. Rileggi lo stato prima di procedere.',
          )
        return false
      } finally {
        if (pending.current === controller) {
          pending.current = null
          setBusy(false)
        }
      }
    },
    [],
  )
  useEffect(() => {
    void load()
    return () => pending.current?.abort()
  }, [load])
  const checking = project?.runs.some(
    (run) =>
      run.status === 'checking' ||
      run.workflow?.status === 'running' ||
      run.workflow?.status === 'approved',
  )
  const gated = project?.runs.some((run) => run.workflow?.status === 'gate')
  useEffect(() => {
    if ((!checking && !gated) || !project || error || busy) return
    const timer = setTimeout(() => void load(project.id, undefined, true), checking ? 800 : 5000)
    return () => clearTimeout(timer)
  }, [checking, gated, busy, project, error, load])
  const disabled = busy || !!error
  async function add(event: FormEvent<HTMLFormElement>) {
    const form = event.currentTarget
    const parsed = Registration.safeParse({
      ...values(event),
      key: crypto.randomUUID(),
      root: list?.root,
    })
    if (!parsed.success) {
      setError('Inserisci il nome di una sottocartella diretta, senza percorso.')
      return
    }
    if (await load(undefined, parsed.data)) form.reset()
  }
  return (
    <section className="projects" aria-label="Progetti Git">
      <div className="between">
        <p>
          Repository locali · Controlli sulla base Git e piani autorizzati per il profilo Testo.
        </p>
        <Button variant="outline" size="sm" disabled={busy} onClick={() => void load()}>
          <RefreshCw /> Rileggi progetti
        </Button>
      </div>
      <p tabIndex={-1} role="status" ref={status}>
        {busy ? 'Lettura in corso…' : notice}
      </p>
      {error && (
        <p role="alert" className="warning">
          {error}
        </p>
      )}
      <div className="project-grid">
        <aside>
          <h2>Repository</h2>
          {list?.projects.map((item) => (
            <Button
              key={item.id}
              variant="ghost"
              aria-pressed={item.id === wanted}
              disabled={busy}
              onClick={() => void load(item.id)}
            >
              <FolderGit2 />
              {item.name}
            </Button>
          ))}
          <form onSubmit={add}>
            <label>
              Cartella Git
              <input
                name="name"
                disabled={busy}
                placeholder="nome-repository"
                required
                maxLength={80}
              />
            </label>
            <small>Nome della cartella nella root autorizzata all’avvio.</small>
            <Button variant="outline" disabled={busy || !list}>
              <Plus /> Registra progetto
            </Button>
          </form>
        </aside>
        {project ? (
          <Project
            key={project.id}
            data={project}
            disabled={disabled}
            send={(cmd) => load(project.id, cmd)}
          />
        ) : wanted ? (
          <p>
            {list?.projects.find((p) => p.id === wanted)?.name} ·{' '}
            {busy
              ? 'Apertura in corso…'
              : 'Progetto non disponibile. Usa Rileggi progetti per riprovare.'}
          </p>
        ) : (
          <div>
            <h2>Registra un progetto</h2>
            <p>
              Seleziona una cartella Git con almeno un branch locale. Il checkout rimarrà invariato.
            </p>
          </div>
        )}
      </div>
    </section>
  )
}

type Send = (cmd: IntakeCommand) => Promise<boolean>
function Project({ data, disabled, send }: { data: ProjectView; disabled: boolean; send: Send }) {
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
  const [template, setTemplate] = useState('')
  const running = data.runs.some(
    (r) =>
      r.status === 'checking' ||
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
  return (
    <div className="project-main">
      <div className="between">
        <h2>{data.name}</h2>
        <Button
          variant="outline"
          disabled={disabled || !run}
          onClick={() => {
            setId(null)
            setTemplate('')
            setInvalid('')
          }}
        >
          <Plus />
          Nuova richiesta
        </Button>
      </div>
      <section className="project-profile">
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
              {Object.entries(profileCommands).map(([v, label]) => (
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
        <details>
          <summary>Ripristino del profilo</summary>
          <p>
            Disattiva i comandi e chiude le richieste in attesa solo per {data.name}. Lo storico
            resta disponibile.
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
      {data.runs.length > 0 && (
        <label>
          Storico richieste
          <select
            value={run?.id ?? ''}
            disabled={disabled}
            onChange={(event) => setId(event.target.value || null)}
          >
            <option value="">Nuova richiesta</option>
            {data.runs.map((r) => (
              <option key={r.id} value={r.id}>
                {r.id.slice(0, 8)} · {r.branch} · {statuses[r.status]}
              </option>
            ))}
          </select>
        </label>
      )}
      {run ? (
        <Run
          key={run.id}
          run={run}
          send={send}
          scope={scope}
          live={!!data.liveWork}
          disabled={disabled || (running && !run.workflow) || proposed !== data.profile}
        />
      ) : (
        <form onSubmit={start}>
          <h3>Nuova richiesta</h3>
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
          {data.profile === 'test' && (
            <details>
              <summary>Profilo Testo · richieste per il planner</summary>
              <p>
                Solo per il progetto di prova con index.mjs e index.test.mjs nella versione
                iniziale, senza remoti. Scegli un esempio per sostituire i due campi della bozza.
              </p>
              <label>
                Esempio di richiesta
                <select value={template} onChange={(e) => setTemplate(e.target.value)}>
                  <option value="">Testo libero</option>
                  {briefs.map((b, i) => (
                    <option key={b.request} value={i}>
                      {b.request}
                    </option>
                  ))}
                </select>
              </label>
            </details>
          )}
          <label>
            Richiesta originale
            <textarea
              key={'request' + template}
              defaultValue={template ? briefs[Number(template)]?.request : ''}
              name="request"
              required
              maxLength={4000}
              rows={3}
            />
          </label>
          <label>
            Criteri di accettazione
            <textarea
              key={'criteria' + template}
              defaultValue={template ? briefs[Number(template)]?.criterion : ''}
              name="criteria"
              rows={2}
              maxLength={2000}
            />
          </label>
          <label>
            Domanda bloccante (facoltativa)
            <input name="question" maxLength={2000} />
          </label>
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
            <p>Salva o annulla il cambio di profilo prima di avviare.</p>
          )}
          <Button disabled={disabled || !base || proposed !== data.profile}>Avvia richiesta</Button>
        </form>
      )}
      <details>
        <summary>Registro del progetto ({data.audit.length})</summary>
        <ol>
          {data.audit
            .slice()
            .reverse()
            .map((entry) => (
              <li key={entry.version}>
                {new Date(entry.at).toLocaleString('it-IT')} · {events[entry.kind]}{' '}
                {entry.run?.slice(0, 8)}
              </li>
            ))}
        </ol>
      </details>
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
      <h3 aria-live="polite">{statuses[run.status]}</h3>
      <p className="actions">
        <GitBranch />
        {run.branch} · {priorities[run.priority]} · {run.seconds} s
      </p>
      <p>
        Base · <code>{run.sha}</code>
      </p>
      <h4>Richiesta originale</h4>
      <p className="verbatim">{run.request}</p>
      <h4>Criteri di accettazione</h4>
      <p className="verbatim">{run.criteria || 'Non indicati all’avvio'}</p>
      {run.question && <p className="verbatim">Domanda originale · {run.question}</p>}
      {run.answers.map((item) => (
        <div key={item.id}>
          <h4>{item.question}</h4>
          <p className="verbatim">{item.answer}</p>
        </div>
      ))}
      {run.pending && run.status === 'needs_input' && (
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
      <p>
        Profilo · <code>{profileCommands[profile]}</code>
      </p>
      <Work run={run} live={live} send={send} scope={scope} disabled={disabled} />
      {run.status === 'ready' && profile !== 'intake' && (
        <>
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
        </>
      )}
      {run.result && (
        <p>
          {run.result.exit < 0
            ? 'Nessun codice di uscita del controllo'
            : 'Exit ' + run.result.exit}{' '}
          · {run.result.durationMs} ms · {run.sha.slice(0, 12)}
        </p>
      )}
    </section>
  )
}
