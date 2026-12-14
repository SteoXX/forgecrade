import { useEffect, useState } from 'react'
import { workRef, type IntakeCommand, type IntakeRun, type WorkTask } from '@forgecrade/contracts'
import { Button } from './components/ui/button'

const tasks: Record<WorkTask, string> = {
  spaces: 'Spazi',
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
  ambiguous: 'Evidenza incompleta. I worktree restano disponibili per la verifica.',
  conflict: 'Base o evidenze cambiate.',
  stopped: 'Pausa richiesta.',
  exhausted: 'Limite di due correzioni raggiunto.',
  expired: 'Approvazione scaduta.',
  rejected: 'Veto della review.',
  qa: 'QA non confermata.',
}
export function Work({
  run,
  scope,
  send,
  disabled,
  live,
}: {
  run: IntakeRun
  scope: () => { project: string; version: number; key: string }
  send: (cmd: IntakeCommand) => Promise<boolean>
  disabled: boolean
  live: boolean
}) {
  const flow = run.workflow,
    plan = run.proposal,
    gate = flow?.gate
  const [now, setNow] = useState(Date.now)
  useEffect(() => {
    if (flow?.status !== 'gate') return
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [flow?.status])
  if (!plan || (!flow && run.status !== 'ready')) return null
  const expired = gate && now >= gate.expiresAt
  return (
    <section className="work" aria-label="Piano di sviluppo">
      <h3 aria-live="polite">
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
            Autorizza il piano su copie private della base, fino a due correzioni e i controlli
            isolati con <code>node --test index.test.mjs</code>. La QA usa anche casi indipendenti.
            La consegna richiede una decisione separata.
          </p>
          <Button
            disabled={disabled}
            onClick={() =>
              void send({
                ...scope(),
                action: 'launch',
                run: run.id,
                sha: run.sha,
                mode: 'local',
                plan,
              })
            }
          >
            Avvia piano locale
          </Button>
          {live && (
            <details>
              <summary>Provider reale · T3 / Codex</summary>
              <p>
                Solo fixture Testo senza remoti. Invia le istruzioni del profilo e i due file
                sintetici al provider già configurato. Fino a {plan.nodes.length + 1} turni, modello
                gpt-6-luna. Nessun cambio di piano.
              </p>
              <Button
                disabled={disabled}
                onClick={() =>
                  void send({
                    ...scope(),
                    action: 'launch',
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
                  <div className="actions">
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
