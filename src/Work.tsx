import { useEffect, useState, useCallback, useRef } from 'react'
import {
  workRef,
  TextSelection,
  workFiles,
  labelFiles,
  type IntakeCommand,
  type IntakeRun,
  type WorkTask,
} from '@forgecrade/contracts'
import { Button } from './components/ui/button'

const tasks: Record<WorkTask, string> = {
  spaces: 'Spazi',
  trim: 'Solo spazi esterni',
  lower: 'Minuscole',
  upper: 'Maiuscole',
  examples: 'Test',
  qa: 'QA',
  review: 'Review',
}
const states = {
  running: 'Piano in esecuzione',
  paused: 'Piano sospeso',
  gate: 'Decisione richiesta',
  approved: 'Verifica della ref',
  delivered: 'Integrato nella ref locale',
  rejected: 'Integrazione rifiutata',
}
const verdicts = {
  written: 'Commit verificato',
  logic: 'Requisito non soddisfatto',
  approved: 'Approvato',
  rejected: 'Rifiutato',
  passed: 'Test superati',
}
const causes = {
  ambiguous:
    'Evidenza incompleta. Confronta il turno originale, la ricevuta e lo SHA del worktree prima di intervenire.',
  auth: 'Autenticazione non confermata. Verifica la sessione autorizzata.',
  quota: 'Quota esaurita. Controlla il piano e il turno originale.',
  rate_limit: 'Limite di frequenza raggiunto. Controlla lo stato del turno originale.',
  timeout: 'Tempo scaduto. Verifica lo stato del turno e le ricevute locali.',
  provider: 'Provider o modello non disponibile. Verifica il profilo autorizzato.',
  conflict: 'Base o evidenze cambiate.',
  stopped: 'Pausa richiesta.',
  exhausted: 'Limite di due correzioni raggiunto.',
  expired: 'Approvazione scaduta.',
  rejected: 'Veto della review.',
  qa: 'QA non confermata.',
}
function Composer({ run, scope, send, disabled }: Omit<WorkProps, 'live'>) {
  const [invalid, setInvalid] = useState(false)
  const prior = run.selection
  const space = prior?.operations.find((o) => o === 'trim' || o === 'spaces')
  const letters = prior?.operations.find((o) => o === 'upper' || o === 'lower')
  return (
    <section className="work" aria-label="Composizione del piano">
      <h3>Profilo Testo</h3>
      <p>
        Specifica il comportamento della richiesta e dei criteri qui sopra. Il planner locale legge
        queste scelte e verifica i file nel commit di base. Usa solo repository di prova senza
        remoti e dati sintetici.
      </p>
      <form
        onSubmit={(event) => {
          event.preventDefault()
          const fields = new FormData(event.currentTarget)
          const pair = fields.get('pair')
          const selection = TextSelection.safeParse({
            operations: [fields.get('spaces'), fields.get('letters')].filter(Boolean),
            files: pair === 'index' ? workFiles : pair === 'label' ? labelFiles : [],
            input: fields.get('input'),
            expected: fields.get('expected'),
          })
          setInvalid(!selection.success)
          if (selection.success)
            void send({
              ...scope(),
              action: 'compose',
              run: run.id,
              sha: run.sha,
              selection: selection.data,
            })
        }}
      >
        <div className="project-pair">
          <label>
            Spazi
            <select name="spaces" defaultValue={space ?? ''}>
              <option value="">Invariati</option>
              <option value="trim">Togli solo quelli esterni</option>
              <option value="spaces">Togli quelli esterni e compatta gli altri</option>
            </select>
          </label>
          <label>
            Lettere
            <select name="letters" defaultValue={letters ?? ''}>
              <option value="">Invariate</option>
              <option value="upper">Maiuscole</option>
              <option value="lower">Minuscole</option>
            </select>
          </label>
        </div>
        <label>
          File ammessi
          <select name="pair" defaultValue={prior?.files[0]?.split('.')[0] ?? ''}>
            <option value="">Scegli modulo e test</option>
            <option value="index">{workFiles.join(' + ')}</option>
            <option value="label">{labelFiles.join(' + ')}</option>
          </select>
        </label>
        <div className="project-pair">
          <label>
            Ingresso di esempio
            <input name="input" defaultValue={prior?.input} maxLength={80} />
          </label>
          <label>
            Risultato atteso
            <input name="expected" defaultValue={prior?.expected} maxLength={80} />
          </label>
        </div>
        <small>
          Mostra l’effetto di ogni trasformazione. Gli spazi iniziali e finali contano. Usa lettere
          latine, cifre, spazi e trattini.
        </small>
        {invalid && <p role="alert">Controlla i caratteri dell’esempio.</p>}
        {run.pending && <p role="status">{run.pending} Nessun worker avviato.</p>}
        <Button disabled={disabled}>Proponi piano</Button>
      </form>
    </section>
  )
}
function Suggest({ run, scope, send, disabled, live }: WorkProps) {
  const [allowed, setAllowed] = useState(false)
  const ask = (mode: 'local' | 't3') =>
    void send({
      ...scope(),
      action: 'suggest',
      run: run.id,
      sha: run.sha,
      mode,
      files: [...workFiles],
    })
  return (
    <section className="work" aria-label="Suggerimento dal testo">
      <h3>Proposta dal testo</h3>
      <p>
        Il planner legge la richiesta in italiano e propone operazioni sugli spazi e sulle lettere.
        Il criterio deve contenere un esempio come{' '}
        <code className="verbatim">{'"  Luna  BLU " → "luna  blu"'}</code>. Il controllo
        dell’esempio resta locale.
      </p>
      <p>
        Solo base standard Testo senza remoti e con dati sintetici. Un solo tentativo in lettura per
        richiesta, fino a tre minuti. I worker richiedono un’autorizzazione separata.
      </p>
      <label className="scope-check">
        <input
          type="checkbox"
          checked={allowed}
          disabled={disabled}
          onChange={(event) => setAllowed(event.target.checked)}
        />
        Autorizzo la lettura di index.mjs e index.test.mjs alla base indicata
      </label>
      <Button disabled={disabled || !allowed} onClick={() => ask('local')}>
        Suggerisci con peer locale
      </Button>
      {live && (
        <details>
          <summary>Planner reale · T3 / Codex</summary>
          <p>
            Un turno con gpt-6-luna sul profilo configurato. Il provider riceve la richiesta ammessa
            e può leggere i due file sintetici. Nessun avvio automatico del piano.
          </p>
          <Button disabled={disabled || !allowed} onClick={() => ask('t3')}>
            Chiedi la proposta a Codex
          </Button>
        </details>
      )}
    </section>
  )
}
type WorkProps = {
  run: IntakeRun
  scope: () => { project: string; version: number; key: string }
  send: (cmd: IntakeCommand) => Promise<boolean>
  disabled: boolean
  live: boolean
}
export function Work({ run, scope, send, disabled, live }: WorkProps) {
  const flow = run.workflow,
    plan = run.proposal,
    gate = flow?.gate
  const [now, setNow] = useState(Date.now)
  const [accepted, setAccepted] = useState('')
  const status = useRef<HTMLHeadingElement>(null)
  const gateFocus = useCallback((element: HTMLDivElement | null) => {
    if (!element) return
    return () => {
      if (!element.contains(document.activeElement)) return
      status.current?.focus({ preventScroll: true })
      status.current?.scrollIntoView({ block: 'nearest', behavior: 'instant' })
    }
  }, [])
  const planning = run.planning
  const confirmation =
    planning?.digest && run.selection
      ? { attempt: planning.id, digest: planning.digest, selection: run.selection }
      : undefined
  const locked = disabled || !!(planning && accepted !== planning.digest)
  useEffect(() => {
    if (flow?.status !== 'gate') return
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [flow?.status])
  if (run.previewBlocked) return <p role="alert">Base o ricevuta non confermata. Avvio sospeso.</p>
  if (planning && !plan)
    return (
      <section className="work" aria-label="Stato del planner">
        <h3>{planning.mode === 't3' ? 'T3 · Codex' : 'Peer locale'} · Tentativo 1 di 1</h3>
        <p role="status">
          {run.plannerPersisting
            ? 'Esito conservato. Registrazione in attesa. Nessun nuovo invio.'
            : run.status === 'planning'
              ? 'Analisi in sola lettura. Nessun worker avviato.'
              : run.pending +
                ' Nessun nuovo invio per questa richiesta.' +
                (planning.issue &&
                ['unclear', 'scope', 'example', 'mismatch'].includes(planning.issue)
                  ? ' Crea una nuova richiesta per precisare il testo.'
                  : '')}
        </p>
        {run.status === 'planning' && !run.plannerPersisting && (
          <Button
            variant="outline"
            disabled={disabled}
            onClick={() =>
              void send({ ...scope(), action: 'cancelPlanner', run: run.id, attempt: planning.id })
            }
          >
            Annulla tentativo
          </Button>
        )}
      </section>
    )
  if (
    !plan &&
    run.profile === 'test' &&
    (run.status === 'ready' || (run.status === 'needs_input' && run.selection))
  )
    return (
      <>
        {!run.selection && (
          <Suggest run={run} scope={scope} send={send} disabled={disabled} live={live} />
        )}
        <Composer run={run} scope={scope} send={send} disabled={disabled} />
      </>
    )
  if (!plan || (!flow && run.status !== 'ready')) return null
  const expired = gate && now >= gate.expiresAt
  return (
    <section className="work" aria-label="Piano di sviluppo">
      <h3 aria-live="polite" tabIndex={-1} ref={status}>
        {flow
          ? flow.status === 'gate' && expired
            ? 'Approvazione scaduta'
            : states[flow.status]
          : 'Piano proposto'}
      </h3>
      <p>
        {flow
          ? flow.mode === 'local'
            ? 'Peer deterministico'
            : 'T3 · Codex · gpt-6-luna'
          : 'Profilo Testo'}{' '}
        · {plan.parallel} worker max · {plan.seconds} s per controllo
      </p>
      {confirmation && (
        <>
          <p>
            Proposta dal testo · {planning?.mode === 't3' ? 'T3 · Codex' : 'Peer locale'} ·
            Tentativo 1 di 1
          </p>
          <p>
            Digest della proposta · <code>{confirmation.digest}</code>
          </p>
        </>
      )}
      {plan.binding && (
        <p>
          Planner v{plan.binding.planner} · Validatore v{plan.binding.validator} · Esempio
          verificabile{' '}
          <code className="verbatim">
            {JSON.stringify(plan.binding.selection.input)} →{' '}
            {JSON.stringify(plan.binding.selection.expected)}
          </code>
        </p>
      )}
      {plan.nodes.some((n) => n.id === 'spaces') && (
        <p>
          Spazi · Elimina quelli esterni e riduce ogni sequenza interna di spazi bianchi a uno
          spazio.
        </p>
      )}
      <ol>
        {plan.nodes.map((node) => (
          <li key={node.id}>
            <strong>{tasks[node.id]}</strong>
            <span>
              {node.needs.length
                ? 'Dopo ' + node.needs.map((n) => tasks[n]).join(' e ')
                : 'Dalla base'}
            </span>
            <code>{node.writes[0] ?? 'Sola lettura'}</code>
          </li>
        ))}
      </ol>
      {!flow && (
        <>
          <p>
            Verifica che piano ed esempio corrispondano alla richiesta e ai criteri. Autorizza il
            piano su copie private della base, fino a due correzioni e i controlli isolati con{' '}
            <code>node --test index.test.mjs</code>. La QA usa anche casi indipendenti. Il runner
            prepara il test con il nome index.test.mjs. La consegna richiede una decisione separata.
          </p>
          {confirmation && (
            <label className="scope-check">
              <input
                type="checkbox"
                disabled={disabled}
                checked={accepted === confirmation.digest}
                onChange={(event) => setAccepted(event.target.checked ? confirmation.digest : '')}
              />
              Confermo operazioni, file, esempio e digest del piano
            </label>
          )}
          <Button
            disabled={locked}
            onClick={() =>
              void send({
                ...scope(),
                action: 'launch',
                ...(confirmation && { confirmation }),
                run: run.id,
                sha: run.sha,
                mode: 'local',
                plan,
              })
            }
          >
            Avvia piano locale
          </Button>
          {live && plan.binding?.source === 'standard' && (
            <details>
              <summary>Provider reale · T3 / Codex</summary>
              <p>
                Solo fixture Testo senza remoti. Invia le istruzioni del profilo e i due file
                sintetici al provider già configurato. Fino a {plan.nodes.length + 1} turni, modello
                gpt-6-luna. Nessun cambio di piano.
              </p>
              <Button
                disabled={locked}
                onClick={() =>
                  void send({
                    ...scope(),
                    action: 'launch',
                    ...(confirmation && { confirmation }),
                    run: run.id,
                    sha: run.sha,
                    mode: 't3',
                    plan,
                  })
                }
              >
                Autorizza piano con Codex
              </Button>
            </details>
          )}
        </>
      )}
      {flow && (
        <>
          {flow.attempts.map((a) => (
            <details key={a.id}>
              <summary>
                {tasks[a.task]} · Tentativo {a.number} ·{' '}
                {a.outcome
                  ? verdicts[a.outcome.verdict]
                  : flow.status === 'running'
                    ? 'In corso'
                    : 'Esito non confermato'}
              </summary>
              <p>
                Ingresso · <code>{a.input}</code>
              </p>
              {a.parents.length > 1 &&
                a.parents.map((id) => (
                  <p key={id}>
                    Genitore · <code>{id}</code>
                  </p>
                ))}
              {a.outcome && (
                <p>
                  Commit · <code>{a.outcome.commit}</code>
                  {a.outcome.exit !== undefined &&
                    ' · Exit ' + a.outcome.exit + ' · ' + a.outcome.durationMs + ' ms'}
                  {a.outcome.reason && ' · ' + a.outcome.reason}
                </p>
              )}
            </details>
          ))}
          {flow.pendingDelivery && (
            <p role="status">
              Consegna incerta. Rileggi il progetto per verificare la ref e il registro senza
              ripetere l’integrazione.
            </p>
          )}
          {flow.reason && (
            <p className="warning">
              {causes[flow.reason]} Nessun nuovo invio per questa richiesta.
            </p>
          )}
          {flow.status === 'running' && (
            <Button
              variant="outline"
              disabled={disabled}
              onClick={() => void send({ ...scope(), action: 'pause', run: run.id })}
            >
              Sospendi senza reinvio
            </Button>
          )}
          {gate && (
            <>
              <p>
                SHA esaminato · <code>{gate.candidate}</code>
              </p>
              <p>
                Destinazione · <code>{workRef(run.id)}</code>
              </p>
              {flow.diff && (
                <details>
                  <summary>Diff del candidato</summary>
                  <pre>{flow.diff}</pre>
                </details>
              )}
              {flow.status === 'gate' && !expired && flow.diff && (
                <>
                  <p>
                    Scade alle {new Date(gate.expiresAt).toLocaleTimeString('it-IT')}. Il branch e
                    il checkout resteranno invariati.
                  </p>
                  <div className="actions" ref={gateFocus}>
                    {(['approve', 'reject'] as const).map((choice) => (
                      <Button
                        key={choice}
                        variant={choice === 'approve' ? 'default' : 'outline'}
                        disabled={disabled}
                        onClick={() =>
                          void send({ ...scope(), action: 'decide', run: run.id, gate, choice })
                        }
                      >
                        {choice === 'approve' ? 'Integra nella ref locale' : 'Rifiuta integrazione'}
                      </Button>
                    ))}
                  </div>
                </>
              )}
            </>
          )}
        </>
      )}
    </section>
  )
}
