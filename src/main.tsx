import { StrictMode, lazy, Suspense, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Theme } from './shared'
import './base.css'

const path = location.pathname.replace(/\/$/, '')
const routes = {
  '/app': { title: 'Console demo', Page: lazy(() => import('./Console')) },
  '/workspace': { title: 'Stato locale', Page: lazy(() => import('./Workspace')) },
  '/task': { title: 'Revisione locale', Page: lazy(() => import('./Task')) },
  '/beta': { title: 'Beta locale', Page: lazy(() => import('./Beta')) },
}
const route = Object.entries(routes).find(([url]) => url === path)?.[1]
const Page = route?.Page ?? lazy(() => import('./Landing'))
document.title = 'Forgecrade · ' + (route?.title ?? 'Software factory')
function Application() {
  const [dark, setDark] = useState(Boolean(route))
  return (
    <Theme.Provider value={{ dark, toggle: () => setDark((x) => !x) }}>
      <div data-theme={dark ? 'dark' : 'light'} className="shell">
        {/* biome-ignore lint/a11y/useValidAnchor: keyboard skip link preserves hash-based navigation. */}
        <a
          href="#main"
          className="skip"
          onClick={(event) => {
            event.preventDefault()
            const main = document.getElementById('main')
            main?.focus({ preventScroll: true })
            main?.scrollIntoView({ block: 'start' })
          }}
        >
          Vai al contenuto
        </a>
        <Suspense
          fallback={
            <p role="status" className="p-6">
              Caricamento…
            </p>
          }
        >
          <Page />
        </Suspense>
      </div>
    </Theme.Provider>
  )
}
const root = document.getElementById('root')
if (root)
  createRoot(root).render(
    <StrictMode>
      <Application />
    </StrictMode>,
  )
