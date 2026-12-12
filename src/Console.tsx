import RunDetail from './RunDetail'
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import {
  AlertTriangle,
  ArrowLeft,
  ArrowUpRight,
  Check,
  ChevronDown,
  ChevronRight,
  FileCode2,
  FlaskConical,
  History,
  Inbox,
  ListFilter,
  ListOrdered,
  Menu,
  PanelLeft,
  Plus,
  Radio,
  RefreshCw,
  Rows3,
  Search,
  ShieldCheck,
  SlidersHorizontal,
  Workflow,
} from 'lucide-react'
import { Button } from './components/ui/button'
import { Modal } from './components/ui/dialog'
import { duration, examples, ready, repos, states, type Repo, type Run } from './runs'
import { Pipeline, Project, State } from './Pipeline'
import { Brand, ThemeSwitch } from './shared'
import './console.css'

const views = {
  pipeline: 'Pipeline',
  queue: 'Coda',
  reviews: 'Approvazioni',
  history: 'Cronologia',
  ...Object.fromEntries(Object.keys(repos).map((k) => [k, k])),
}
const names: Record<string, string> = views
const navigation = [
  ['pipeline', Workflow],
  ['queue', ListOrdered],
  ['reviews', ShieldCheck],
  ['history', History],
] as const
const repoNames = Object.keys(repos).filter((k): k is Repo => Object.hasOwn(repos, k))
type Scenario = 'sample' | 'empty' | 'error' | 'recovering'
type Popup = 'scenarios' | 'review' | 'new' | 'search' | 'menu' | null

function currentRoute() {
  const hash = location.hash.slice(1)
  return hash && hash !== 'main' ? hash : 'pipeline'
}

function RunList({
  runs,
  compact,
  toggle,
  canReset,
  reset,
}: {
  runs: Run[]
  compact: boolean
  toggle: () => void
  canReset: boolean
  reset: () => void
}) {
  const [filter, setFilter] = useState('')
  const visible = runs.filter((r) => !filter || r.status === filter)
  return (
    <section className="run-list" aria-label="Elenco run">
      <div className="list-heading">
        <h2>
          Run <small>{visible.length}</small>
        </h2>
        <label className="filter">
          <ListFilter />
          <select
            aria-label="Filtra per stato"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          >
            <option value="">Tutti gli stati</option>
            {Object.entries(states)
              .filter(([id]) => runs.some((r) => r.status === id))
              .map(([id, s]) => (
                <option key={id} value={id}>
                  {s.label}
                </option>
              ))}
          </select>
          <ChevronDown />
        </label>
        <Button
          size="icon"
          variant="outline"
          aria-pressed={compact}
          aria-label="Densità compatta"
          title="Densità compatta"
          onClick={toggle}
        >
          <Rows3 />
        </Button>
      </div>
      {visible.length ? (
        <div className={'panel run-table' + (compact ? ' compact' : '')}>
          <div className="run-row header">
            <span>Commessa</span>
            <span>Repository</span>
            <span>Stato</span>
            <span>Durata</span>
          </div>
          {visible.map((r) => (
            <a key={r.id} className="run-row" href={'#run-' + r.id}>
              <span className="run-title">
                <span className="mono">#{r.id}</span>
                {r.title}
              </span>
              <Project name={r.repo} />
              <State value={r.status} />
              <span className="mono elapsed">{duration(r.seconds)}</span>
              <ChevronRight />
            </a>
          ))}
        </div>
      ) : (
        <div className="panel blank">
          <Inbox />
          <h2>Nessuna run</h2>
          <p>
            {filter
              ? 'Nessun risultato per questo stato.'
              : 'Non ci sono run da mostrare in questa vista.'}
          </p>
          {filter ? (
            <Button variant="outline" onClick={() => setFilter('')}>
              Rimuovi filtro
            </Button>
          ) : canReset ? (
            <Button onClick={reset}>Ripristina dati demo</Button>
          ) : (
            <Button asChild variant="outline">
              <a href="#pipeline">Vai alla pipeline</a>
            </Button>
          )}
        </div>
      )}
    </section>
  )
}

function Console() {
  const [runs, setRuns] = useState(examples)
  const [route, setRoute] = useState(currentRoute)
  const [scenario, setScenario] = useState<Scenario>('sample')
  const [compact, setCompact] = useState(false)
  const [collapsed, setCollapsed] = useState(false)
  const [query, setQuery] = useState('')
  const [popup, setPopup] = useState<Popup>(null)
  const [origin, setOrigin] = useState('pipeline')
  const opener = useRef<HTMLElement | null>(null)
  const heading = useRef<HTMLElement>(null)
  const [notice, setNotice] = useState('')
  const empty = scenario === 'empty'
  const data = empty ? [] : runs
  const queue = data.filter((r) => r.status !== 'done')
  const reviews = data.filter(ready)
  const current = data.find((r) => 'run-' + r.id === route)
  const selected =
    route === 'pipeline' || route === 'queue'
      ? queue
      : route === 'reviews'
        ? reviews
        : route === 'history'
          ? data.filter((r) => r.status === 'done')
          : data.filter((r) => r.repo === route)
  const title = Object.hasOwn(names, route) ? names[route] : 'Run'
  const open = useCallback((which: Popup) => {
    opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null
    setQuery('')
    setPopup(which)
  }, [])
  function close(focus = true) {
    setPopup(null)
    if (focus)
      requestAnimationFrame(() =>
        opener.current?.isConnected
          ? opener.current.focus()
          : heading.current?.focus({ preventScroll: true }),
      )
  }
  const previousRoute = useRef(route)
  useLayoutEffect(() => {
    if (previousRoute.current !== route) {
      previousRoute.current = route
      window.scrollTo({ top: 0, left: 0, behavior: 'instant' })
      heading.current?.focus({ preventScroll: true })
    }
  }, [route])
  useEffect(() => {
    function navigate() {
      if (!current && Object.hasOwn(names, route)) setOrigin(route)
      setRoute(currentRoute())
      setPopup(null)
      setNotice('')
    }
    function key(e: KeyboardEvent) {
      if (!popup && (e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        open('search')
      }
    }
    window.addEventListener('keydown', key)
    window.addEventListener('hashchange', navigate)
    return () => {
      window.removeEventListener('keydown', key)
      window.removeEventListener('hashchange', navigate)
    }
  }, [popup, current, route, open])
  useEffect(() => {
    if (scenario !== 'recovering') return
    const id = window.setTimeout(() => {
      setScenario('sample')
      setNotice('Connessione ripristinata. Stato della demo recuperato.')
    }, 850)
    return () => window.clearTimeout(id)
  }, [scenario])
  function decide(status: 'done' | 'paused' | 'review') {
    if (!current) return
    setRuns((items) =>
      items.map((r) =>
        r.id === current.id ? { ...r, status, stage: status === 'done' ? 5 : 4 } : r,
      ),
    )
    setNotice(
      status === 'done'
        ? 'Approvazione simulata. Nessuna modifica reale.'
        : status === 'paused'
          ? 'Revisione sospesa.'
          : 'Revisione ripresa.',
    )
    close(false)
  }
  function simulate(value: Scenario) {
    if (value === 'sample') setRuns(examples)
    setScenario(value)
    setNotice('')
    close(false)
    location.hash = 'pipeline'
    requestAnimationFrame(() => heading.current?.focus({ preventScroll: true }))
  }
  function create(form: FormData) {
    const text = String(form.get('title')).trim()
    const repo = repoNames.find((r) => r === form.get('repo'))
    if (!text || !repo) return
    const id = String(Math.max(48, ...runs.map((r) => Number(r.id))) + 1).padStart(3, '0')
    setRuns((items) => [
      { id, title: text, task: text, repo, sha: 'a124bc2', seconds: 0, stage: 0, status: 'queued' },
      ...(empty ? [] : items),
    ])
    setScenario('sample')
    close(false)
    location.hash = 'run-' + id
  }
  function followLink(id: string) {
    if (popup) close(location.hash === '#' + id)
  }
  const sidebar = (
    <>
      <nav aria-label="Navigazione console">
        <div className="eyebrow">Area di lavoro</div>
        {navigation.map(([id, Icon]) => (
          <a
            key={id}
            href={'#' + id}
            onClick={() => followLink(id)}
            aria-current={route === id ? 'page' : undefined}
          >
            <Icon />
            {names[id]}
            {id === 'queue' && <small>{queue.length}</small>}
            {id === 'reviews' && reviews.length > 0 && (
              <small className="flag">{reviews.length}</small>
            )}
          </a>
        ))}
        <div className="eyebrow">Repository</div>
        {repoNames.map((repo) => (
          <a
            key={repo}
            href={'#' + repo}
            onClick={() => followLink(repo)}
            aria-current={route === repo ? 'page' : undefined}
          >
            <Project name={repo} />
          </a>
        ))}
      </nav>
      <div className="side-bottom">
        <a href="/">
          <ArrowUpRight />
          Vai alla factory
        </a>
        <button type="button" onClick={() => open('scenarios')}>
          <SlidersHorizontal />
          Scenari demo
        </button>
      </div>
    </>
  )
  const searchResults = data.filter((r) =>
    (r.id + ' ' + r.title + ' ' + r.repo).toLowerCase().includes(query.trim().toLowerCase()),
  )
  return (
    <div className={'console' + (collapsed ? ' collapsed' : '')}>
      <aside className="sidebar">
        <Brand />
        {sidebar}
      </aside>
      <div className="workspace">
        <header className="bar">
          <Button
            size="icon"
            variant="ghost"
            className="desktop"
            aria-label="Mostra o nascondi barra laterale"
            aria-expanded={!collapsed}
            onClick={() => setCollapsed(!collapsed)}
          >
            <PanelLeft />
          </Button>
          <Button
            size="icon"
            variant="ghost"
            className="mobile"
            aria-label="Apri navigazione"
            onClick={() => open('menu')}
          >
            <Menu />
          </Button>
          <span className="crumb">
            Console <ChevronRight /> <b>{current ? 'Run #' + current.id : title}</b>
          </span>
          <button
            type="button"
            className="search"
            aria-label="Cerca run… Ctrl K"
            aria-keyshortcuts="Control+k Meta+k"
            onClick={() => open('search')}
          >
            <Search />
            <span>Cerca run…</span>
            <kbd>Ctrl K</kbd>
          </button>
          <ThemeSwitch />
          <button
            type="button"
            onClick={() => open('scenarios')}
            className="demo-label"
            title="Scenari demo"
          >
            <FlaskConical />
            Dati sintetici
          </button>
        </header>
        <main id="main" ref={heading} tabIndex={-1}>
          {current && (
            <a href={'#' + origin} className="back">
              <ArrowLeft /> {names[origin]}
            </a>
          )}
          <div role="status">
            {notice && (
              <p className="notice">
                <Check />
                {notice}
              </p>
            )}
          </div>
          {scenario === 'error' || scenario === 'recovering' ? (
            <div className="panel blank" role="status">
              {scenario === 'error' ? (
                <>
                  <AlertTriangle />
                  <h1>Connessione interrotta</h1>
                  <p>Errore simulato. Le decisioni precedenti restano disponibili alla ripresa.</p>
                  <Button
                    variant="accent"
                    onClick={() => {
                      setScenario('recovering')
                      heading.current?.focus({ preventScroll: true })
                    }}
                  >
                    <RefreshCw />
                    Riconnetti
                  </Button>
                </>
              ) : (
                <>
                  <Radio />
                  <h1>Ripresa in corso…</h1>
                  <p>Recupero delle run dalla memoria della demo.</p>
                </>
              )}
            </div>
          ) : current ? (
            <RunDetail
              key={current.id}
              run={current}
              review={() => open('review')}
              resume={() => decide('review')}
            />
          ) : route.startsWith('run-') ? (
            <section className="panel blank">
              <Inbox />
              <h1>Run demo non più disponibile</h1>
              <p>
                La run non è presente nei dati attuali. Le nuove run si perdono al ricaricamento.
              </p>
              <Button asChild variant="outline">
                <a href={'#' + origin}>
                  <ArrowLeft /> Torna a {names[origin]}
                </a>
              </Button>
            </section>
          ) : (
            <>
              <div className="page-title">
                <div className="title-cluster">
                  <h1>{title}</h1>
                  {route === 'pipeline' && (
                    <span className="runtime">
                      <i />
                      Locale
                    </span>
                  )}
                </div>
                <Button variant="accent" onClick={() => open('new')}>
                  <Plus />
                  Nuova run
                </Button>
              </div>
              {route === 'pipeline' && data[0] && <Pipeline run={reviews[0] ?? data[0]} />}
              <RunList
                key={route + scenario + runs.length}
                runs={selected}
                compact={compact}
                toggle={() => setCompact(!compact)}
                canReset={empty}
                reset={() => simulate('sample')}
              />
            </>
          )}
        </main>
      </div>
      <div id="portal" />
      {popup === 'review' && current?.status === 'review' && (
        <Modal
          title="Simula approvazione"
          hint="La decisione vale solo in questa demo. Nessun merge o invio esterno."
          onClose={close}
        >
          <div className="summary">
            <b>
              #{current.id} · {current.title}
            </b>
            <p>{current.task}</p>
            <p className="mono">
              {current.sha} → {current.repo}/main
            </p>
            <p>Rischio simulato · Medio</p>
          </div>
          <div className="actions">
            <Button variant="outline" onClick={() => decide('paused')}>
              Sospendi
            </Button>
            <Button variant="accent" onClick={() => decide('done')}>
              <Check />
              Approva nella demo
            </Button>
          </div>
        </Modal>
      )}
      {popup === 'menu' && (
        <Modal title="Forgecrade" hint="Console locale" onClose={close}>
          <div className="mobile-nav">{sidebar}</div>
        </Modal>
      )}
      {popup === 'search' && (
        <Modal title="Cerca run" hint="Cerca per numero, commessa o repository." onClose={close}>
          <input
            aria-label="Cerca"
            placeholder="Cerca…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <div className="options">
            {searchResults.map((r) => (
              <a href={'#run-' + r.id} key={r.id} onClick={() => close(route === 'run-' + r.id)}>
                <span className="mono muted">#{r.id}</span>
                {r.title}
              </a>
            ))}
            {!searchResults.length && <p>Nessun risultato</p>}
          </div>
        </Modal>
      )}
      {popup === 'scenarios' && (
        <Modal
          title="Scenari demo"
          hint="Dati sintetici in memoria. Ricaricando la pagina si annullano le modifiche."
          onClose={close}
        >
          <div className="options">
            <button type="button" onClick={() => simulate('empty')}>
              <Inbox />
              Mostra coda vuota
            </button>
            <button type="button" onClick={() => simulate('error')}>
              <AlertTriangle />
              Simula disconnessione
            </button>
            <button type="button" onClick={() => simulate('sample')}>
              <RefreshCw />
              Ripristina dati demo
            </button>
          </div>
        </Modal>
      )}
      {popup === 'new' && (
        <Modal
          title="Nuova run"
          hint="Usa solo dati inventati. Aggiungerai una commessa alla coda simulata."
          onClose={close}
        >
          <form
            onSubmit={(e) => {
              e.preventDefault()
              create(new FormData(e.currentTarget))
            }}
          >
            <label>
              Titolo della commessa
              <input
                name="title"
                placeholder="Es. Ricerca per cliente"
                required
                maxLength={70}
                pattern=".*\S.*"
              />
            </label>
            <label>
              Repository
              <select name="repo">
                {repoNames.map((r) => (
                  <option key={r}>{r}</option>
                ))}
              </select>
            </label>
            <Button variant="accent" type="submit">
              <FileCode2 />
              Aggiungi alla coda
            </Button>
          </form>
        </Modal>
      )}
    </div>
  )
}
export default Console
