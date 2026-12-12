import { StrictMode, lazy, Suspense, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Theme } from './shared'
import './base.css'

const path = location.pathname.replace(/\/$/, '')
const app = path === '/app'
const workspace = path === '/workspace'
const Page = workspace
  ? lazy(() => import('./Workspace'))
  : app
    ? lazy(() => import('./Console'))
    : lazy(() => import('./Landing'))
document.title = workspace
  ? 'Forgecrade · Stato locale'
  : app
    ? 'Forgecrade · Console'
    : 'Forgecrade · Software factory'
function Prototype() {
  const [dark, setDark] = useState(app || workspace)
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
      <Prototype />
    </StrictMode>,
  )
