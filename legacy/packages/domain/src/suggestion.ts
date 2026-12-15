import { createHash } from 'node:crypto'
import {
  workFiles,
  workLimits,
  type IntakeCommand,
  type IntakeRun,
  type Planning,
  type Reservation,
  type SuggestionResult,
  type TextSelection,
  type WorkPlan,
} from '@forgecrade/contracts'
import { Conflict } from './conflict.js'
import { sameWork, selectionIssue, validateWork } from './workflow.js'

type Command = Extract<IntakeCommand, { action: 'suggest' }>
type Ops = TextSelection['operations']
type Scope = { id: string; identity?: string; root?: string }
function check(value: unknown): asserts value {
  if (!value) throw new Conflict('Unconfirmed planner evidence')
}
const hash = (data: unknown) => createHash('sha256').update(JSON.stringify(data)).digest('hex')
export function plannerContext(
  scope: Scope,
  run: IntakeRun,
  cmd: Command,
  version: Reservation['version'] = 2,
) {
  check(
    scope.identity &&
      scope.root &&
      cmd.sha === run.sha &&
      scope.id === cmd.project &&
      cmd.run === run.id,
  )
  return hash([
    'suggest-v' + version,
    scope.root,
    scope.identity,
    scope.id,
    run.id,
    run.configuration,
    run.profile,
    run.branch,
    run.sha,
    run.request,
    run.criteria,
    run.question,
    run.answers,
    run.priority,
    run.seconds,
    cmd.files,
    cmd.mode,
    cmd.key,
  ])
}
export function suggestionDigest(planning: Planning, plan: WorkPlan) {
  return hash([
    'preview-v' + planning.version,
    planning.context,
    planning.id,
    planning.token,
    planning.mode,
    planning.startedAt,
    planning.expiresAt,
    plan,
  ])
}

// Only a small vocabulary of text-formatting instructions can enter a provider prompt.
// No user examples, identifiers, answers, filesystem paths or arbitrary text leave this boundary.
const legacyWords = new Set(
  (
    'per le la il lo un una gli i della del delle nel nelle di in da e poi prima quindi anche alla alle con solo soltanto tutti tutte ' +
    'etichette etichetta titoli titolo biblioteca scheda schede rubrica elenco catalogo testo testi riga righe parole lettere caratteri frase frasi ' +
    'rimuovi togli elimina taglia ripulisci compatta normalizza riduci comprimi spazi spaziatura doppi multipli ripetuti esterni iniziali finali interni singoli ' +
    'converti trasforma metti rendi porta usa scrivi tutto minuscolo minuscole maiuscolo maiuscole sistema migliora formatta uniforma'
  ).split(' '),
)
const words = new Set([...legacyWords, 'quelli'])
// Frozen for replay of v1 reservations only.
function grammarV1(text: string): Ops | undefined {
  const has = (p: RegExp) => p.test(text)
  const trim = has(/\b(esterni|iniziali e finali|finali e iniziali)\b/)
  const compact = has(/\b(compatta|normalizza|riduci|comprimi)\b/)
  const removal = has(/\b(rimuovi|togli|elimina|taglia)\b/)
  const lower = has(/\b(minuscolo|minuscole)\b/),
    upper = has(/\b(maiuscolo|maiuscole)\b/)
  if (
    (upper && lower) ||
    trim !== removal ||
    (trim || compact) !== has(/\b(spazi|spaziatura)\b/) ||
    (trim && compact && has(/\b(solo|soltanto)\b/)) ||
    (has(/\b(iniziali|finali)\b/) && !trim) ||
    (has(/\b(interni|doppi|multipli|ripetuti|singoli)\b/) && !compact) ||
    (!trim && !compact && !lower && !upper)
  )
    return undefined
  const ops: Ops = []
  if (compact) ops.push('spaces')
  else if (trim) ops.push('trim')
  if (lower || upper) ops.push(lower ? 'lower' : 'upper')
  return ops
}

// Grammar v2 consumes the entire request. In particular, "spaces" requires
// explicit permission for both removing outer and collapsing inner whitespace.
const context =
  /^(?:per (?:le etichette|i titoli|le schede|le righe)(?: della (?:biblioteca|rubrica)| del (?:catalogo|testo))?),? /
const outer =
  /^(?:rimuovi|togli|elimina|taglia) (?:gli )?spazi (?:esterni|iniziali e finali|finali e iniziali)$/
const onlyOuter =
  /^(?:rimuovi|togli|elimina|taglia) (?:solo|soltanto) (?:gli )?spazi (?:esterni|iniziali e finali|finali e iniziali)$/
const inner = /^(?:compatta|comprimi) (?:gli spazi|quelli) interni$/
const letterCase =
  /^(?:converti|trasforma|metti|porta|scrivi) (?:(?:il testo|i titoli|le etichette|tutto) )?in (minuscolo|maiuscolo)$/
function grammarV2(text: string): Ops | undefined {
  const body = text.replace(context, '')
  // An "e" between the two ends of the string is part of the qualifier.
  const clauses = body.split(
    / (?:e |e poi |e quindi |poi |quindi )(?=rimuovi |togli |elimina |taglia |compatta |comprimi |converti |trasforma |metti |porta |scrivi )/,
  )
  const ops: Ops = []
  const first = clauses[0] ?? ''
  if (outer.test(first) || (clauses.length === 1 && onlyOuter.test(first))) {
    clauses.shift()
    if (outer.test(first) && inner.test(clauses[0] ?? '')) {
      clauses.shift()
      ops.push('spaces')
    } else ops.push('trim')
  }
  if (clauses.length) {
    const match = letterCase.exec(clauses.shift() ?? '')
    if (!match) return undefined
    ops.push(match[1] === 'minuscolo' ? 'lower' : 'upper')
  }
  return !clauses.length && ops.length ? ops : undefined
}

export function plannerInput(run: IntakeRun) {
  const legacy = run.planning?.version === 1
  const raw = run.request.trim().toLowerCase().replace(/\s+/g, ' ')
  const text = legacy
    ? raw
        .replace(/[.,;:!]+/g, ' ')
        .replace(/\s+/g, ' ')
        .trim()
    : raw.replace(/[.!]$/, '')
  if (
    !text ||
    run.request.length > 240 ||
    run.question.trim() ||
    text
      .replace(/,/g, '')
      .split(' ')
      .some((word) => !(legacy ? legacyWords : words).has(word))
  )
    return { issue: 'scope' } as const
  const ops = legacy ? grammarV1(text) : grammarV2(text)
  if (!ops) return { issue: 'unclear' } as const
  const criterion = run.criteria.trim() || run.answers[0]?.answer.trim() || ''
  const match =
    /^"([A-Za-z0-9 À-ÖØ-öø-ÿ-]{1,80})"\s*(?:->|→)\s*"([A-Za-z0-9 À-ÖØ-öø-ÿ-]{0,80})"$/u.exec(
      criterion,
    )
  if (!match) return { issue: 'example' } as const
  const selection: TextSelection = {
    operations: ops,
    files: [...workFiles],
    input: match[1] ?? '',
    expected: match[2] ?? '',
  }
  if (selectionIssue(selection)) return { issue: 'example' } as const
  return { text, selection } as const
}
export function openPlanning(
  scope: Scope,
  run: IntakeRun,
  cmd: Command,
  reservation: Reservation,
  at: number,
) {
  check(
    !run.planning &&
      !run.proposal &&
      !run.selection &&
      run.status === 'ready' &&
      run.profile === 'test' &&
      reservation.context === plannerContext(scope, run, cmd, reservation.version) &&
      reservation.id !== run.id &&
      reservation.id !== cmd.key,
  )
  run.planning = {
    ...reservation,
    mode: cmd.mode,
    startedAt: at,
    expiresAt: at + workLimits.plannerMs,
  }
  run.status = 'planning'
}
const problems = {
  cancelled:
    'Tentativo annullato. Verifica in sola lettura se il provider ha già ricevuto la richiesta.',
  rate_limit:
    'Limite di frequenza raggiunto. Verifica lo stato del turno originale prima di procedere.',
  quota: 'Quota esaurita. Controlla il piano e il turno originale senza cambiare provider.',
  timeout: 'Tempo scaduto. Verifica il turno originale e la ricevuta locale.',
  provider: 'Modello o provider non disponibile. Conserva il profilo autorizzato.',
  auth: 'Autenticazione non confermata. Verifica la sessione autorizzata.',
  scope: 'Richiesta fuori dal profilo di formattazione.',
  unclear: 'Operazione non univoca.',
  example: 'Il criterio deve mostrare tutte le trasformazioni con un esempio coerente.',
  source: 'La base standard o i due file autorizzati non sono confermati.',
  mismatch: 'Il suggerimento non corrisponde alla richiesta e al criterio.',
  unconfirmed:
    'Esito incerto. Confronta il turno originale con la ricevuta e la base. Tentativo sospeso.',
}
export function finishPlanning(run: IntakeRun, data: SuggestionResult, at: number) {
  const p = run.planning
  check(
    p &&
      run.status === 'planning' &&
      p.context === data.context &&
      p.token === data.token &&
      p.id === data.id &&
      at >= p.startedAt,
  )
  const verifiedAt = data.verifiedAt ?? at
  check(
    (p.version === 1) === (data.verifiedAt === undefined) &&
      verifiedAt >= p.startedAt &&
      verifiedAt <= at,
  )
  const { result } = data
  const input = plannerInput(run)
  if ('issue' in result) {
    p.issue = result.issue
    run.pending = problems[result.issue]
    run.status = 'needs_input'
    return
  }
  check(
    !('issue' in input) &&
      verifiedAt < p.expiresAt &&
      sameWork(result.suggestion.ops, input.selection.operations) &&
      sameWork(result.selection, input.selection) &&
      result.plan.binding?.source === 'standard',
  )
  const turn = result.turn
  check(!!turn === (p.mode === 't3'))
  if (turn) {
    check(
      turn.inputSha === run.sha &&
        turn.startedAt >= p.startedAt &&
        turn.completedAt >= turn.startedAt &&
        turn.completedAt <= verifiedAt,
    )
    p.turn = turn
  }
  run.selection = result.selection
  const plan = validateWork(run, result.plan, data.project)
  check(result.digest === suggestionDigest(p, plan))
  p.digest = result.digest
  run.proposal = plan
  run.status = 'ready'
}
export function verifyConfirmation(
  run: IntakeRun,
  cmd: Extract<IntakeCommand, { action: 'launch' }>,
) {
  const p = run.planning
  if (!p) {
    check(!cmd.confirmation)
    return
  }
  const c = cmd.confirmation
  check(
    c &&
      p.digest &&
      p.digest === c.digest &&
      c.attempt === p.id &&
      sameWork(c.selection, run.selection) &&
      c.digest === suggestionDigest(p, cmd.plan),
  )
}
