import { useCallback, useEffect, useRef, useState, type RefObject } from 'react'
import type { BrowserPlan, IntegrationDecision, IntegrationGate } from '@forgecrade/contracts'
import { ShieldCheck, X } from 'lucide-react'
import { Button } from './components/ui/button'

export function PlanReview({
  result,
  plan,
  now,
  online,
  decide,
}: {
  result: RefObject<HTMLSpanElement | null>
  plan: BrowserPlan
  now: number
  online: boolean
  decide: (input: IntegrationDecision) => void
}) {
  const [selected, setSelected] = useState<IntegrationGate>()
  const dialog = useRef<HTMLDialogElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const trackTrigger = useCallback(
    (button: HTMLButtonElement | null) => {
      trigger.current = button
      if (!button) return
      return () => {
        if (document.activeElement === button) result.current?.focus()
        trigger.current = null
      }
    },
    [result],
  )
  const gate = plan.status === 'awaiting_approval' ? plan.gate : undefined
  const allowed =
    gate &&
    online &&
    !plan.paused &&
    now < gate.expiresAt &&
    gate.sources.every((s) => plan.reviews.some((r) => r.sha === s.sha && r.change))
  const current = allowed && gate.id === selected?.id
  useEffect(() => {
    if (selected) dialog.current?.showModal()
  }, [selected])
  useEffect(() => {
    if (selected && !current) dialog.current?.querySelector('button')?.focus()
  }, [selected, current])
  function close() {
    dialog.current?.close()
    setSelected(undefined)
    if (trigger.current && !trigger.current.disabled) trigger.current.focus()
    else result.current?.focus()
  }
  function submit(choice: IntegrationDecision['choice']) {
    if (!selected || !current || Date.now() >= selected.expiresAt) return
    dialog.current?.close()
    setSelected(undefined)
    result.current?.focus()
    decide({ gate: selected, choice })
  }
  return (
    <>
      {gate && (
        <div className="decision">
          <div>
            <strong>
              <ShieldCheck /> Integrazione locale
            </strong>
            <p>
              Rischio locale · <code>{gate.destination}</code>
            </p>
            <p>Scadenza {new Date(gate.expiresAt).toLocaleString('it-IT')}</p>
            {gate.candidateSha && (
              <p>
                SHA candidato <code>{gate.candidateSha}</code>
              </p>
            )}
            {plan.reviews.some((r) => !r.change) && <p>Una o più modifiche non sono leggibili.</p>}
          </div>
          <button
            type="button"
            ref={trackTrigger}
            onBlur={(event) => {
              if (event.currentTarget.disabled) result.current?.focus()
            }}
            className="btn accent"
            disabled={!allowed}
            onClick={() => setSelected(gate)}
          >
            Esamina richiesta
          </button>
        </div>
      )}
      {selected && (
        <dialog
          ref={dialog}
          aria-labelledby="gate-title"
          onCancel={(event) => {
            event.preventDefault()
            close()
          }}
        >
          <div className="between">
            <h2 id="gate-title">Integra la fattura</h2>
            <Button size="icon" variant="ghost" aria-label="Chiudi" onClick={close}>
              <X />
            </Button>
          </div>
          <p>
            Approva per creare un riferimento Git nel solo repository sintetico. Rifiuta per
            chiudere la richiesta senza integrarla.
          </p>
          <dl>
            <dt>Destinazione · Rischio locale</dt>
            <dd>{selected.destination}</dd>
            <dt>Progetto · Run</dt>
            <dd>
              {selected.project} · {selected.run}
            </dd>
            <dt>Base</dt>
            <dd>{selected.baseSha}</dd>
            {selected.candidateSha && (
              <>
                <dt>SHA candidato testato e revisionato</dt>
                <dd>{selected.candidateSha}</dd>
              </>
            )}
            {selected.sources.map((s) => (
              <div key={s.task}>
                <dt>
                  {s.task} · Tentativo {s.attempt}
                </dt>
                <dd>{s.sha}</dd>
              </div>
            ))}
            <dt>SHA-256 del comando</dt>
            <dd>{selected.commandHash}</dd>
          </dl>
          <p>
            {selected.actor} · Scadenza {new Date(selected.expiresAt).toLocaleString('it-IT')}
          </p>
          {!current && <p role="alert">Richiesta non disponibile. Chiudi e verifica lo stato.</p>}
          <div className="actions">
            <Button variant="outline" disabled={!current} onClick={() => submit('reject')}>
              Rifiuta
            </Button>
            <Button variant="accent" disabled={!current} onClick={() => submit('approve')}>
              Approva integrazione
            </Button>
          </div>
        </dialog>
      )}
    </>
  )
}
