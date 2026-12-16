import { createContext, useContext } from 'react'
import { Moon, Sun } from 'lucide-react'
import { Button } from './components/ui/button'

export const Theme = createContext({ dark: false, toggle: () => {} })
export function ThemeSwitch() {
  const { dark, toggle } = useContext(Theme)
  const title = dark ? 'Usa tema chiaro' : 'Usa tema scuro'
  return (
    <Button onClick={toggle} title={title} aria-label={title} variant="ghost" size="icon">
      {dark ? <Sun /> : <Moon />}
    </Button>
  )
}
export function Brand() {
  return (
    <a
      className="brand inline-flex items-center gap-2"
      href="/"
      aria-label="Forgecrade, pagina iniziale"
    >
      <img width="32" height="32" src="/mark.svg" alt="" />
      Forgecrade
    </a>
  )
}
