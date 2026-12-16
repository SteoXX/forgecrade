import {
  ArrowUpRight,
  Braces,
  Check,
  ClipboardList,
  GitFork,
  Monitor,
  ScanLine,
  ShieldCheck,
} from 'lucide-react'
import { duration, states, repos, type Repo, type Run, type Status } from './runs'
import { Button } from './components/ui/button'

export function State({ value }: { value: Status }) {
  const { color, label, icon: Icon } = states[value]
  return (
    <span className="state" style={{ color }}>
      <Icon />
      {label}
    </span>
  )
}
export function Project({ name }: { name: Repo }) {
  const { icon: Icon, color } = repos[name]
  return (
    <span className="project">
      <Icon style={{ color }} />
      {name}
    </span>
  )
}
const nodes = [
  { name: 'Brief', by: 'Analista', icon: ClipboardList, phase: 0 },
  { name: 'Piano', by: 'Architetto', icon: GitFork, phase: 1 },
  { name: 'Frontend', by: 'Dev UI', icon: Monitor, phase: 2 },
  { name: 'Backend', by: 'Dev API', icon: Braces, phase: 2 },
  { name: 'Verifica', by: 'Revisore', icon: ScanLine, phase: 3 },
  { name: 'Approvazione', by: 'Tu', icon: ShieldCheck, phase: 4 },
] as const

export function Pipeline({ run }: { run: Run }) {
  return (
    <section className="pipeline panel" aria-label="Pipeline in evidenza">
      <div className="pipe-head">
        <a href={'#run-' + run.id}>
          <span className="mono muted">#{run.id}</span> {run.title}
        </a>
        <State value={run.status} />
        <Button asChild size="sm" variant="ghost">
          <a href={'#run-' + run.id}>
            Dettagli <ArrowUpRight />
          </a>
        </Button>
      </div>
      <div className="canvas">
        <div className="graph">
          <svg
            aria-hidden="true"
            className="edges"
            viewBox="0 0 1000 200"
            preserveAspectRatio="none"
          >
            <path d="M92 100H296 M296 100H376 Q398 100 398 78V72 Q398 50 420 50H500 M376 100 Q398 100 398 122V128 Q398 150 420 150H500 M500 50H580 Q602 50 602 72V78 Q602 100 624 100H704 M500 150H580 Q602 150 602 128V122 Q602 100 624 100 M704 100H908" />
            {run.status === 'review' && <path className="wire" d="M704 100H908" />}
          </svg>
          <svg
            aria-hidden="true"
            className="edges mobile-edges"
            viewBox="0 0 300 180"
            preserveAspectRatio="none"
          >
            <path d="M70 23H230V56H70V90 M230 56V90 M70 90V124H230V90 M70 124V157H230" />
            {run.status === 'review' && <path className="wire" d="M70 157H230" />}
          </svg>
          {nodes.map(({ name, by, icon: Icon, phase }, i) => {
            const current = phase === run.stage
            const finished = phase < run.stage
            return (
              <div
                key={name}
                className={'node n' + i + (finished ? ' finished' : current ? ' current' : '')}
                style={
                  {
                    '--tone': current
                      ? states[run.status].color
                      : finished
                        ? 'var(--positive)'
                        : 'var(--muted)',
                  } as React.CSSProperties
                }
              >
                <Icon />
                <div>
                  <b>{name}</b>
                  <small>{by}</small>
                </div>
                <span
                  className="led"
                  role="img"
                  aria-label={
                    finished ? 'Fase completata' : current ? states[run.status].label : 'In attesa'
                  }
                >
                  {finished && <Check />}
                </span>
              </div>
            )
          })}
        </div>
        <div className="canvas-foot mono">
          <span>
            {run.repo} / {run.sha}
          </span>
          <span>{duration(run.seconds)}</span>
        </div>
      </div>
    </section>
  )
}
