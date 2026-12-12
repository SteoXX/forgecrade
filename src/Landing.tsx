import { useEffect, useState } from 'react'
import {
  ArrowRight,
  ArrowUpRight,
  ArrowDown,
  Braces,
  Check,
  ClipboardList,
  FileText,
  GitFork,
  Menu,
  Pause,
  Play,
  Plus,
  RotateCcw,
  ScanLine,
  X,
} from 'lucide-react'
import { Brand, ThemeSwitch } from './shared'
import { Button } from './components/ui/button'
import './landing.css'

const steps = [
  {
    name: 'Brief',
    role: 'Analista',
    icon: FileText,
    label: 'Requisiti',
    note: 'L’analista definisce i campi del CSV e i filtri da mantenere.',
    result:
      'Il file deve contenere solo le righe filtrate, con le intestazioni visibili nella tabella.',
  },
  {
    name: 'Piano',
    role: 'Architetto',
    icon: GitFork,
    label: 'Piano di lavoro',
    note: 'L’architetto divide la commessa tra interfaccia e generazione del file.',
    result:
      'Due attività indipendenti preparano il pulsante di esportazione e il formato delle righe. Un test le collega.',
  },
  {
    name: 'Build',
    role: 'Sviluppatore',
    icon: Braces,
    label: 'Modifiche',
    note: 'Lo sviluppatore implementa l’esportazione su un ramo isolato.',
    result:
      'La vista ordini passa i filtri attivi al generatore CSV. La modifica resta separata dal ramo principale.',
  },
  {
    name: 'Verifica',
    role: 'Revisore',
    icon: ScanLine,
    label: 'Rapporto di verifica',
    note: 'Il revisore controlla il file e ti consegna la modifica da approvare.',
    result:
      'Il revisore confronta le righe esportate con gli ordini visibili e verifica la gestione di virgole e accenti.',
  },
] as const
const faq = [
  [
    'Questa demo modifica il mio repository?',
    'No. Tutte le commesse sono sintetiche e le azioni della console restano nel browser. Ricaricando la pagina si riparte dai dati di esempio.',
  ],
  [
    'Quale parte del lavoro resta sotto il mio controllo?',
    'Nel flusso proposto puoi ispezionare il piano, leggere il diff e decidere se proseguire. Nella demo puoi simulare la decisione senza pubblicare codice.',
  ],
  [
    'Cosa significa local-first?',
    'Il progetto prevede di tenere repository, stato e test sulla tua macchina. Un provider AI remoto richiederebbe l’invio di contesto autorizzato. Questa anteprima non invoca provider.',
  ],
] as const

export default function Landing() {
  const local = document.documentElement.dataset.beta === 'local'
  const [index, setIndex] = useState(0)
  const [playing, setPlaying] = useState(false)
  const [menu, setMenu] = useState(false)
  const step = steps[index] ?? steps[0]
  useEffect(() => {
    if (!menu) return
    document.querySelector<HTMLElement>('#site-links a')?.focus()
    function closeOnEscape(event: KeyboardEvent) {
      if (event.key === 'Escape') {
        setMenu(false)
        document.getElementById('nav-toggle')?.focus()
      }
    }
    function leave(event: FocusEvent) {
      if (event.target instanceof Element && !event.target.closest('.site-nav')) setMenu(false)
    }
    document.addEventListener('keydown', closeOnEscape)
    document.addEventListener('focusin', leave)
    return () => {
      document.removeEventListener('keydown', closeOnEscape)
      document.removeEventListener('focusin', leave)
    }
  }, [menu])
  useEffect(() => {
    if (!playing) return
    const id = window.setTimeout(() => {
      if (index === steps.length - 1) setPlaying(false)
      else setIndex((i) => i + 1)
    }, 3400)
    return () => window.clearTimeout(id)
  }, [playing, index])
  function choose(n: number) {
    setIndex(n)
    setPlaying(false)
  }
  function play() {
    if (!playing && index === steps.length - 1) setIndex(0)
    setPlaying(!playing)
  }
  function demo() {
    setIndex(0)
    setPlaying(true)
    const panel = document.getElementById('linea')
    panel?.focus({ preventScroll: true })
    panel?.scrollIntoView({
      block: 'nearest',
      behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'instant' : 'smooth',
    })
  }
  return (
    <div className="landing">
      <header className="site-nav frame">
        <Brand />
        {/* biome-ignore lint/a11y/useKeyWithClickEvents: delegated activation from native links includes Enter. */}
        <nav id="site-links" data-open={menu} onClick={() => setMenu(false)}>
          <a href="#linea">La factory</a>
          <a href="#processo">Come funziona</a>
          <a href="#faq">FAQ</a>
        </nav>
        <div className="flex items-center gap-3">
          <ThemeSwitch />
          <Button asChild>
            <a href={local ? '/beta' : '/app'}>
              {local ? 'Beta locale' : 'Apri demo'} <ArrowUpRight />
            </a>
          </Button>
          <Button
            id="nav-toggle"
            aria-label="Menu"
            aria-expanded={menu}
            aria-controls="site-links"
            variant="ghost"
            size="icon"
            onClick={() => setMenu(!menu)}
          >
            {menu ? <X /> : <Menu />}
          </Button>
        </div>
      </header>
      <main id="main" tabIndex={-1}>
        <section className="hero frame">
          <div className="hero-copy">
            <div className="eyebrow flex items-center gap-3">
              <span className="slashes" /> Software factory · Local-first
            </div>
            <h1>
              Dal brief <br />
              al <em>codice</em>
              <span>.</span>
            </h1>
            <p>
              Per chi sviluppa e revisiona software. Segui il piano, controlla i test e decidi quali
              modifiche approvare.
              {local
                ? ' La beta usa progetti sintetici sul tuo computer.'
                : ' Prova il flusso con dati di esempio.'}
            </p>
            <div className="flex items-center gap-5">
              <Button size="lg" variant="accent" onClick={demo}>
                <Play fill="currentColor" /> Avvia la demo
              </Button>
              <a className="how" href="#processo">
                Come funziona <ArrowDown />
              </a>
            </div>
          </div>
          <div className="factory">
            <div className="gridpaper" />
            <picture>
              <source media="(max-width: 720px)" srcSet="/factory-small.webp" />
              <img
                src="/factory.webp"
                fetchPriority="high"
                width="1536"
                height="1024"
                alt="Linea di produzione in miniatura. Due bracci robotici si passano una commessa lungo il nastro."
              />
            </picture>
            <div className="diagram-caption eyebrow">
              <span className="cross" />
              Fig. 01 &nbsp; / &nbsp; Linea di produzione
            </div>
            <span className="cross corner" />
            {steps.map((s, i) => (
              <button
                type="button"
                key={s.role}
                className={'pin pin-' + i}
                aria-label={'0' + (i + 1) + ' · Mostra fase ' + s.name}
                aria-pressed={i === index}
                onClick={() => choose(i)}
              >
                <span className="mono">0{i + 1}</span>
              </button>
            ))}
          </div>
        </section>

        <section
          id="linea"
          tabIndex={-1}
          aria-label="Demo della linea di produzione"
          className="frame flow"
        >
          <div className="flow-head">
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
              <span className="eyebrow flex items-center gap-2 muted">
                <ClipboardList /> Commessa #048
              </span>
              <strong>Esportazione ordini in CSV</strong>
            </div>
            <div className="flex items-center gap-1">
              <span className="sample mono">Dati sintetici</span>
              <Button
                variant="ghost"
                size="icon"
                title="Ricomincia"
                aria-label="Ricomincia"
                onClick={() => choose(0)}
              >
                <RotateCcw />
              </Button>
              <Button
                variant="outline"
                size="icon"
                title={playing ? 'Pausa' : 'Riproduci'}
                aria-label={playing ? 'Pausa' : 'Riproduci'}
                onClick={play}
              >
                {playing ? <Pause /> : <Play />}
              </Button>
            </div>
          </div>
          <div className="stages">
            {steps.map(({ name, role, icon: Icon }, i) => (
              <button
                type="button"
                key={name}
                onClick={() => choose(i)}
                aria-pressed={i === index}
                className={i < index ? 'done' : ''}
              >
                <span className="stage-icon">{i < index ? <Check /> : <Icon />}</span>
                <span>
                  <span className="stage-name">{name}</span>
                  <small>{role}</small>
                </span>
                {i !== steps.length - 1 && (
                  <span className="rail" data-moving={playing && index === i}>
                    <i />
                  </span>
                )}
              </button>
            ))}
          </div>
          <div className="note flex items-center gap-3" aria-live="polite" aria-atomic="true">
            <span className="mono">0{index + 1} / 04</span>
            <p>{step.note}</p>
          </div>
        </section>
        <section id="processo" className="frame lower">
          <div>
            <div className="eyebrow">
              <span className="slashes" /> Il processo
            </div>
            <h2>
              Una commessa,
              <br />
              <em>quattro ruoli.</em>
            </h2>
          </div>
          <div className="explain">
            {steps.map((s, i) => (
              <article key={s.name}>
                <span className="mono">0{i + 1}</span>
                <div>
                  <h3>{s.label}</h3>
                  <p>{s.result}</p>
                </div>
              </article>
            ))}
            <Button asChild variant="accent">
              <a href="/app#run-048">
                Esplora la run #048 <ArrowRight />
              </a>
            </Button>
          </div>
        </section>
        <section className="frame lower" id="faq">
          <div>
            <div className="eyebrow">
              <span className="slashes" /> FAQ
            </div>
            <h2>
              Domande
              <br />
              <em>frequenti.</em>
            </h2>
          </div>
          <div>
            {faq.map(([q, a]) => (
              <details key={q}>
                <summary>
                  {q}
                  <Plus />
                </summary>
                <p>{a}</p>
              </details>
            ))}
          </div>
        </section>
      </main>
      <footer className="frame flex flex-wrap items-center justify-between gap-5">
        <Brand />
        <span className="mono muted">Prototipo locale · Dati sintetici</span>
        <a href="/app">Console demo ↗</a>
      </footer>
    </div>
  )
}
