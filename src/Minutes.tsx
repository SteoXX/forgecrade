import { useCallback, useRef } from 'react'
import { formatBrief, type FormatCommand, type FormatView } from '@forgecrade/contracts'
import { Button } from './components/ui/button'

const reasons = {
  LOGIC: 'Risultato non conforme',
  TESTS: 'Test di regressione insufficienti',
  SCOPE: 'Modifiche fuori ambito',
  UNREADABLE: 'File non leggibili',
  OTHER: 'Altro problema bloccante',
}
const labels = {
  empty: 'Da registrare',
  registered: 'Pronto',
  running: 'Codex in esecuzione',
  paused: 'Da riconciliare',
  uncertain: 'Decisione registrata · Consegna da verificare',
  failed: 'Verifica non superata',
  review: 'In attesa di approvazione',
  expired: 'Approvazione scaduta',
  invalidated: 'Revisione da verificare · Approvazione sospesa',
  rejected: 'Consegna rifiutata',
  delivered: 'Consegnato nella ref locale',
}
export function Minutes({
  view,
  send,
  online,
  now,
}: {
  view: FormatView
  send: (command: FormatCommand) => void
  online: boolean
  now: number
}) {
  const { status, project, evidence, gate, reviewer } = view
  const expired = status === 'review' && gate && now >= gate.expiresAt
  const gateDisabled = !online || !!expired
  const label = useRef<HTMLElement>(null)
  const gateFocus = useCallback((element: HTMLDivElement | null) => {
    if (!element) return
    return () => {
      if (!element.contains(document.activeElement)) return
      label.current?.focus({ preventScroll: true })
      label.current?.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
    }
  }, [])
  function submit(command: FormatCommand) {
    if (command.action !== 'approve' && command.action !== 'reject')
      label.current?.focus({ preventScroll: true })
    send(command)
  }
  return (
    <section className="minutes" aria-label="Minutes">
      <div className="between">
        <h2>Minutes · Formattazione orari</h2>
        <strong role="status" tabIndex={-1} ref={label}>
          {expired ? labels.expired : labels[status]}
        </strong>
      </div>
      <p>{formatBrief.request}</p>
      <p>{formatBrief.criterion}</p>
      <p>
        Test consentito · <code>{formatBrief.command}</code>
      </p>
      {project && (
        <p>
          Base · <code>{project.base}</code> · Tentativo 1
        </p>
      )}
      {status === 'empty' && (
        <Button disabled={!online} onClick={() => submit({ action: 'register' })}>
          Crea e registra Minutes
        </Button>
      )}
      {status === 'registered' && project && (
        <Button
          disabled={!online}
          onClick={() => submit({ ...project, ...formatBrief, action: 'start' })}
        >
          Avvia Minutes con Codex
        </Button>
      )}
      {status === 'paused' && project && (
        <Button disabled={!online} onClick={() => submit({ ...project, action: 'reconcile' })}>
          Riconcilia Minutes
        </Button>
      )}
      {status === 'uncertain' && project && evidence && (
        <>
          <p>La verifica rilegge la ref e gli oggetti Git. La consegna non verrà ripetuta.</p>
          <Button
            disabled={!online}
            onClick={() => submit({ ...project, action: 'observe', candidate: evidence.candidate })}
          >
            Verifica consegna
          </Button>
        </>
      )}
      {evidence && (
        <>
          <p>
            SHA candidato · <code>{evidence.candidate}</code>
          </p>
          <p>
            Exit {evidence.exit} · {evidence.output || 'Output non disponibile'}
          </p>
          <details>
            <summary>Diff del modulo e del test</summary>
            <pre>{evidence.diff}</pre>
          </details>
        </>
      )}
      {reviewer && (
        <p>
          Review indipendente in sola lettura · <code>{reviewer.inputSha}</code>
        </p>
      )}
      {view.draftChanged && (
        <p className="warning">
          La bozza locale è cambiata. Lo SHA e i test mostrati riguardano la revisione storica.
        </p>
      )}
      {view.reason && (
        <p>
          Veto del reviewer · {reasons[view.reason]} ({view.reason})
        </p>
      )}
      {status === 'review' && gate && (
        <>
          <p>
            Solo creazione locale di <code>{gate.destination}</code> · Scade alle{' '}
            {new Date(gate.expiresAt).toLocaleTimeString('it-IT')}
          </p>
          <div className="actions" key={gateDisabled ? 'disabled' : 'active'} ref={gateFocus}>
            <Button disabled={gateDisabled} onClick={() => submit({ ...gate, action: 'approve' })}>
              Approva consegna locale
            </Button>
            <Button
              variant="outline"
              disabled={gateDisabled}
              onClick={() => submit({ ...gate, action: 'reject' })}
            >
              Rifiuta consegna
            </Button>
          </div>
        </>
      )}
    </section>
  )
}
