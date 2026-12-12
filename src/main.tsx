import { StrictMode, lazy, Suspense, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Theme } from './shared'
import './base.css'

const app = location.pathname.replace(/\/$/, '') === '/app'
const Page = app ? lazy(() => import('./Console')) : lazy(() => import('./Landing'))
document.title = app ? 'Forgecrade · Console' : 'Forgecrade · Software factory'
function Prototype() {
  const [dark, setDark] = useState(app)
  return (
    <Theme.Provider value={{ dark, toggle: () => setDark((x) => !x) }}>
      <div data-theme={dark ? 'dark' : 'light'} className="shell">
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
