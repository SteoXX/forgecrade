import {
  Box,
  Boxes,
  Hexagon,
  Timer,
  CircleCheck,
  CircleDashed,
  CirclePause,
  ShieldCheck,
  LoaderCircle,
} from 'lucide-react'

export const repos = {
  'atlas-web': { icon: Box, color: 'var(--blue)' },
  'core-api': { icon: Hexagon, color: 'var(--positive)' },
  'infra-kit': { icon: Boxes, color: 'var(--purple)' },
}
export type Repo = keyof typeof repos
export const states = {
  review: { label: 'Da approvare', color: 'var(--warning)', icon: ShieldCheck },
  running: { label: 'In corso', color: 'var(--blue)', icon: LoaderCircle },
  queued: { label: 'In coda', color: 'var(--muted)', icon: CircleDashed },
  paused: { label: 'In pausa', color: 'var(--warning)', icon: CirclePause },
  done: { label: 'Completata', color: 'var(--positive)', icon: CircleCheck },
  waiting: { label: 'In attesa', color: 'var(--muted)', icon: Timer },
}
export type Status = Exclude<keyof typeof states, 'waiting'>
export type Run = {
  id: string
  title: string
  repo: Repo
  sha: string
  status: Status
  seconds: number
  stage: number
  task: string
}
export const examples: Run[] = [
  {
    id: '048',
    title: 'Esportazione ordini in CSV',
    repo: 'atlas-web',
    sha: 'c8f73ab',
    status: 'review',
    seconds: 492,
    stage: 4,
    task: 'Esportare le righe filtrate in CSV mantenendo le intestazioni.',
  },
  {
    id: '047',
    title: 'Rate limit per le API pubbliche',
    repo: 'core-api',
    sha: '85fb6dd',
    status: 'running',
    seconds: 317,
    stage: 2,
    task: 'Applicare una soglia di richieste per client.',
  },
  {
    id: '046',
    title: 'Aggiornamento token di colore',
    repo: 'atlas-web',
    sha: 'a78e91f',
    status: 'running',
    seconds: 168,
    stage: 3,
    task: 'Unificare i colori dei controlli nei due temi.',
  },
  {
    id: '045',
    title: 'Cache delle dipendenze in CI',
    repo: 'infra-kit',
    sha: 'f725d2c',
    status: 'queued',
    seconds: 0,
    stage: 0,
    task: 'Riutilizzare le dipendenze per lo stesso lockfile.',
  },
  {
    id: '044',
    title: 'Validazione dei webhook',
    repo: 'core-api',
    sha: 'ee3ce98',
    status: 'queued',
    seconds: 0,
    stage: 0,
    task: 'Gestire i payload non conformi allo schema.',
  },
  {
    id: '043',
    title: 'Ricerca per numero ordine',
    repo: 'atlas-web',
    sha: 'cee019f',
    status: 'done',
    seconds: 404,
    stage: 5,
    task: 'Aggiungere il filtro per numero ordine.',
  },
  {
    id: '042',
    title: 'Report di copertura',
    repo: 'infra-kit',
    sha: '63488c1',
    status: 'done',
    seconds: 623,
    stage: 5,
    task: 'Riepilogare la copertura dei test.',
  },
]
export const stages = ['Brief', 'Piano', 'Build', 'Verifica', 'Approvazione']
export function duration(seconds: number) {
  return seconds === 0
    ? '—'
    : Math.floor(seconds / 60) + 'm ' + String(seconds % 60).padStart(2, '0') + 's'
}
export function ready(run: Run) {
  return run.status === 'review' || run.status === 'paused'
}
export function timeline(run: Run) {
  const messages = [
    run.task,
    'Attività suddivise tra interfaccia e logica applicativa.',
    'Modifiche raccolte nel worktree della run.',
    'Controlli della fixture superati.',
    run.status === 'done'
      ? 'Modifica approvata nella demo.'
      : run.status === 'paused'
        ? 'Revisione sospesa. Puoi riprenderla.'
        : 'Serve una decisione sulla modifica.',
  ]
  return stages.map(
    (name, i) =>
      ({
        name,
        status: i < run.stage ? 'done' : i === run.stage ? run.status : 'waiting',
        text:
          i > run.stage || run.status === 'queued'
            ? 'In attesa di avvio.'
            : i === run.stage && run.status === 'running'
              ? 'Elaborazione in corso.'
              : messages[i],
        elapsed:
          i > run.stage || !run.seconds
            ? '—'
            : i === 0
              ? '0m 00s'
              : duration(Math.round((run.seconds * i) / Math.min(run.stage, stages.length - 1))),
      }) as const,
  )
}
