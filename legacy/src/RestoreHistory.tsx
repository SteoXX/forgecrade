import { useState, type FormEvent } from 'react'
import { RestoreReport, SnapshotRequest } from '@forgecrade/contracts'
import { Button } from './components/ui/button'

export function RestoreHistory({ disabled, pilot }: { disabled: boolean; pilot: boolean }) {
  const [pending, setPending] = useState(false)
  const [result, setResult] = useState<RestoreReport>()
  const [error, setError] = useState('')
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const request = SnapshotRequest.safeParse(Object.fromEntries(new FormData(event.currentTarget)))
    if (disabled || !request.success || pending) return
    setResult(undefined)
    setError('')
    setPending(true)
    try {
      const response = await fetch('/api/beta/projects/history/restore', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'X-Forgecrade': 'projects-v1' },
        body: JSON.stringify(request.data),
        signal: AbortSignal.timeout(35000),
      })
      if (!response.ok) {
        setError(
          'Ripristino rifiutato. Verifica impronta, root, spazio ed evidenze della copia originale.',
        )
        return
      }
      const report = RestoreReport.parse(await response.json())
      if (report.digest !== request.data.digest) throw new Error('Unconfirmed')
      setResult(report)
    } catch {
      setError('Esito incerto. Controlla HISTORY.json nella cartella restored prima di riprovare.')
    } finally {
      setPending(false)
    }
  }
  return (
    <details>
      <summary>Ripristina una copia storica</summary>
      <p>
        Usa l’impronta ottenuta a servizio fermo con{' '}
        {pilot ? (
          <code>node apps/local/dist/cli.js snapshot pilot</code>
        ) : (
          <>
            <code>pnpm snapshot local</code> o <code>pnpm snapshot t3</code>
          </>
        )}
        . Il ripristino crea una cartella separata. Progetti attivi, sessioni e approvazioni restano
        invariati.
      </p>
      <form onSubmit={submit}>
        <label>
          Impronta SHA-256 del backup
          <input
            name="digest"
            required
            pattern="[0-9a-f]{64}"
            maxLength={64}
            disabled={disabled || pending}
            onChange={() => {
              setResult(undefined)
              setError('')
            }}
          />
        </label>
        <Button variant="outline" disabled={disabled || pending}>
          Ripristina separatamente
        </Button>
      </form>
      {pending && <p role="status">Verifica del registro e degli oggetti Git…</p>}
      {error && (
        <p role="alert" className="warning">
          {error}
        </p>
      )}
      {result && (
        <div role="status">
          <strong>Copia storica verificata</strong>
          <p>
            <code>restored/{result.folder}</code> · Progetti {result.projects} · Repository Git{' '}
            {result.repositories} · Ricevute T3 {result.receipts}
          </p>
          <p>
            Nessun lavoro riavviato. Da verificare manualmente {result.unresolved}. Confronta SHA,
            ricevute e stato dei turni originali prima di intervenire.
          </p>
        </div>
      )}
    </details>
  )
}
