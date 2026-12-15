import { useLayoutEffect, useRef, useState } from 'react'
import {
  ArrowRight,
  ChevronDown,
  CircleCheck,
  CircleDashed,
  Clock3,
  FileText,
  GitBranch,
  History,
  Layers3,
  ShieldCheck,
  SquareTerminal,
} from 'lucide-react'
import { Button } from './components/ui/button'
import { Project, State } from './Pipeline'
import { duration, ready, states, timeline, type Run } from './runs'

export default function RunDetail({
  run,
  review,
  resume,
}: {
  run: Run
  review: () => void
  resume: () => void
}) {
  const [tab, setTab] = useState('Timeline')
  const [file, setFile] = useState('')
  const action = useRef<HTMLButtonElement>(null)
  const confirmation = useRef<HTMLHeadingElement>(null)
  const previousStatus = useRef(run.status)
  useLayoutEffect(() => {
    if (previousStatus.current === run.status) return
    previousStatus.current = run.status
    const target = action.current ?? confirmation.current
    target?.focus({ preventScroll: true })
    target?.scrollIntoView({ block: 'center', behavior: 'instant' })
  }, [run.status])
  const entries = timeline(run)
  const files = [
    { name: 'brief.md', content: run.task },
    {
      name: 'piano.md',
      content: '1. Interfaccia\n2. Logica applicativa\n3. Verifica del risultato',
    },
    {
      name: 'modifiche.txt',
      content: 'Revisione ' + run.sha + '\n' + run.title + '\nRamo demo/' + run.id + ' → main',
    },
    {
      name: 'test-report.txt',
      content: 'Fixture locale · ' + run.repo + '\nEsito simulato: superato\n' + run.task,
    },
    {
      name: 'decisione.txt',
      content: 'Approvazione simulata sulla revisione ' + run.sha + '. Nessuna scrittura reale.',
    },
  ].slice(0, run.stage)
  return (
    <>
      <div className="page-title detail-heading">
        <div>
          <div className="eyebrow muted mb-2">Run #{run.id}</div>
          <h1>{run.title}</h1>
        </div>
        <State value={run.status} />
      </div>
      <div className="run-meta">
        <Project name={run.repo} />
        <span>
          <GitBranch />
          demo/{run.id}
        </span>
        <span className="mono">{run.sha}</span>
        <span>
          <Clock3 />
          {duration(run.seconds)}
        </span>
      </div>
      <div className="detail-grid">
        <section className="panel detail-main">
          <fieldset className="tabs" aria-label="Viste della run">
            {['Timeline', 'Log', 'Artifact'].map((name, i) => (
              <button
                type="button"
                key={name}
                onClick={() => setTab(name)}
                aria-pressed={tab === name}
              >
                {i === 0 ? <History /> : i === 1 ? <SquareTerminal /> : <Layers3 />}
                {name}
                {i === 2 && <small>{files.length}</small>}
              </button>
            ))}
          </fieldset>
          {tab === 'Timeline' ? (
            <ol className="timeline">
              {entries.map(({ name, text, status, elapsed }) => (
                <li key={name} style={{ color: states[status].color }}>
                  {status === 'done' ? (
                    <CircleCheck />
                  ) : status === 'review' ? (
                    <ShieldCheck />
                  ) : (
                    <CircleDashed />
                  )}
                  <div>
                    <b>{name}</b>
                    <p>{text}</p>
                  </div>
                  <span className="mono">{elapsed}</span>
                </li>
              ))}
            </ol>
          ) : tab === 'Log' ? (
            <div className="logs mono">
              <p>Sessione demo / #{run.id}</p>
              {entries
                .filter((e) => e.status !== 'waiting')
                .map((e) => (
                  <p key={e.name}>
                    [{e.elapsed}] {e.name} · {states[e.status].label}
                    <br />
                    {e.text}
                  </p>
                ))}
            </div>
          ) : (
            <div className="files">
              {files.length === 0 && <p>Gli artifact saranno disponibili dopo il brief.</p>}
              {files.map((f) => (
                <div key={f.name}>
                  <button
                    type="button"
                    aria-expanded={file === f.name}
                    onClick={() => setFile(file === f.name ? '' : f.name)}
                  >
                    <FileText />
                    {f.name}
                    <ChevronDown />
                  </button>
                  {file === f.name && <pre>{f.content}</pre>}
                </div>
              ))}
            </div>
          )}
        </section>
        <aside className="panel decision">
          {run.status === 'done' ? <CircleCheck /> : <ShieldCheck />}
          <h2 ref={confirmation} tabIndex={-1}>
            {run.status === 'paused'
              ? 'Revisione sospesa'
              : run.status === 'review'
                ? 'Approvazione richiesta'
                : run.status === 'done'
                  ? 'Modifica approvata'
                  : 'Nessuna decisione richiesta'}
          </h2>
          <p>
            {run.status === 'done'
              ? 'Approvazione simulata. Nessuna modifica applicata.'
              : ready(run)
                ? 'Controlla la revisione prima di simulare l’integrazione sul ramo principale.'
                : 'La decisione sarà disponibile dopo la verifica.'}
          </p>
          <dl>
            <dt>Destinazione</dt>
            <dd>{run.repo} / main</dd>
            <dt>Revisione</dt>
            <dd className="mono">{run.sha}</dd>
            <dt>Rischio simulato</dt>
            <dd>Medio</dd>
          </dl>
          {ready(run) && (
            <Button
              ref={action}
              variant="accent"
              className="w-full"
              onClick={run.status === 'paused' ? resume : review}
            >
              {run.status === 'paused' ? 'Riprendi revisione' : 'Esamina richiesta'}
              <ArrowRight />
            </Button>
          )}
        </aside>
      </div>
    </>
  )
}
