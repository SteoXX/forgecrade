# Qualifica comparativa M15 Pilot

Il 15 dicembre 2026 il percorso Pilot è stato eseguito su Linux x86_64 con
Bubblewrap e Node 22.22.1 per i soli test del codice sintetico. La copia
legacy deriva da `204c451cc65299db1721692c6fab1f063d06cfd9`. Il percorso
Rust usa un eseguibile release del worktree di migrazione copiato nell'area
di prova. SHA-256 dell’eseguibile di riferimento
`d45dac6195f26ceddc3901173c4f6023b27373fe18ae6a3d413925b82f182d27`.
Legacy e Rust hanno usato alberi temporanei distinti, senza
remoti, credenziali, provider o progetti personali. Lo smoke legacy ha
usato Chrome e un profilo temporaneo in loopback.

## Risultati

| Passaggio | Legacy | Rust |
| --- | --- | --- |
| Inizializzazione | Branch unico `pilot-base` sulla base fissata. Seconda inizializzazione rifiutata. | Stessa base e branch. Seconda inizializzazione rifiutata. |
| Richiesta e piano | Maiuscole con esempio che conserva gli spazi. Quattro tentativi, picco di due prenotazioni. | Stessi ruoli `upper`, `examples`, `qa` e `review`, con gli stessi conteggi. Un suggerimento locale e una conferma del digest. |
| Candidato | Otto vettori indipendenti superati. | Stessa suite e 8/8 vettori superati. Nel confronto diretto i due file candidati coincidono byte per byte. |
| Riapertura al gate | Stessi digest, SHA e identificatori dei tentativi dopo riavvio del servizio. | `audit` e ripetizione di `run` in nuovi processi restituiscono lo stesso report, senza nuove prenotazioni. |
| Decisione e ref | Una decisione produce una ref privata e una voce di reflog. | SHA errato rifiutato senza ref. Approvazione esatta produce una ref e una voce di reflog. La ripetizione non aggiunge una voce. |
| Checkout originale | Branch, indice, bozza modificata e file non tracciato invariati. | Stesse impronte prima e dopo approvazione e ripristini. |
| Archivio | Due ripristini CLI e un ripristino Dashboard, con storico inerte e zero esiti irrisolti. | Manifest SHA-256 verificato, due directory storiche distinte, ref esatta in Git bare e zero esiti irrisolti. Lo storico attivo resta identico. |
| Rifiuti dell'archivio | Lo smoke verifica integrità, pack e identità della sorgente. | Pack temporaneamente mancante e progetto spostato rifiutati prima di creare una nuova copia. Audit attivo identico dopo i rifiuti. |
| Controllo autonomo e stop | Lo smoke trattiene il risultato di un controllo durante l'arresto. L'audit resta leggibile, una seconda istanza è rifiutata e al riavvio rimane un solo risultato. | `check` e `drain` verificati su una build Rust successiva. Ricevuta trattenuta con contesa SQLite durante SIGTERM, seconda istanza rifiutata, audit leggibile e un solo esito registrato. Ripetere `check` rilegge l'esito. |

La base Git è `c9b654a8df01c7da6187ff3d49b3f9a807c4833f`. Nel confronto
diretto entrambi i candidati hanno albero `8b93e2469a0fc48b751305849adae201ffc0290e`.
L'identità dei commit di tentativo è generata per ogni prova. La verifica
segue lo SHA esatto nell'esecuzione di origine, da QA e review fino a ref,
reflog e ripristino. La suite indipendente comune ha impronta SHA-256
`907b24e6edb566010ee2886673ddbfada8a3d6e127fbad3b836be2bdd779c10b`.

## Tempi e scostamenti

Tre coppie di prove hanno usato lo stesso brief, gli stessi due file e
un budget di 15 secondi, senza browser. Il timer principale è la differenza
tra gli eventi durevoli `launch` e `gate`. La QA usa la durata registrata
nel tentativo. I valori sono in millisecondi, in ordine di esecuzione.

| Confine | Legacy | Rust release |
| --- | ---: | ---: |
| Da lancio a gate | 878, 957, 1.119 · mediana 957 | 3.517, 3.566, 3.779 · mediana 3.566 |
| QA | 337, 379, 398 · mediana 379 | 372, 422, 454 · mediana 422 |

L'albero Git candidato coincide in tutte e tre le coppie. Il ritorno al
gate è risultato più lento in Rust su questo carico. La differenza delle
durate QA è inferiore a quella osservata dall'avvio al gate. La prova
riguarda una sola macchina, con attività di sviluppo concorrenti, e non
attribuisce la differenza a un componente.

In una quarta coppia separata, `strace -f -qq -ttt -e trace=execve,execveat`
ha contato gli avvii di `/usr/bin/git` tra i timestamp durevoli. Rust ha
avviato 558 processi Git, con 322 `cat-file` e 165 `config`. La baseline
ne ha avviati 212, con 97 `cat-file` e 44 `rev-parse`. Il tracciamento
resta fuori dai campioni di latenza. Le letture ripetute di oggetti e
configurazione individuano un'area per misure e ottimizzazioni successive,
mantenendo i controlli di identità ai confini delle operazioni.

Nella singola prova browser legacy l'attesa dal comando da tastiera al
gate visibile è stata 1.806 ms. L'invocazione Rust completa `run` ha
impiegato 5.813 ms nel primo campione, inclusi apertura, registrazione e
planner. Nello stesso campione l'audit da un nuovo processo ha impiegato
176 ms, la decisione 5.511 ms e i due restore 615 e 626 ms. Questi tempi
di interfaccia hanno confini distinti.

L'approvazione, il controllo autonomo, lo stop e il ripristino hanno
rispettato gli invarianti del Pilot per le richieste sintetiche eseguite.
La CLI Rust offre due percorsi con richieste prefissate. Il desktop offre anche la composizione interattiva in **Fixture → Pilot**. In GTK si sono verificati creazione senza registrazione implicita, rifiuto della seconda creazione senza sovrascrittura, selezione di una fixture esistente, richiesta personalizzata, diff e una sola consegna privata dopo la conferma nativa. Il budget iniziale visualizzato è di otto richieste. Il layout operativo storico resta in sola lettura. Vedi le [misure successive del percorso ottimizzato](PERFORMANCE.md).

## Ripetere la prova

Nella copia compilata della baseline, con la porta 4317 libera e un profilo
browser disponibile, eseguire il banco completo. Il banco crea e rimuove
il proprio stato temporaneo.

```sh
node apps/local/dist/tests/release-smoke.js --pilot
```

Per ripetere il flusso Rust dalla root di un checkout di migrazione, usare
una directory nuova e leggere lo SHA esatto prima della decisione.

```sh
cargo build --release --locked -p forgecrade-pilot
cargo test --locked -p forgecrade-pilot -- --ignored
root="$(mktemp -d)"
pilot=target/release/forgecrade-pilot
state="$root/Pilot"
"$pilot" init "$state"
printf '// draft\n' >"$state/projects/Pilot/index.mjs"
printf 'notes\n' >"$state/projects/Pilot/notes.txt"
"$pilot" run "$state" >"$root/gate.json"
"$pilot" audit "$state" >"$root/reopened.json"
cmp "$root/gate.json" "$root/reopened.json"
candidate="$(jq -er '.runs[0].candidate' "$root/reopened.json")"
"$pilot" decide "$state" "$candidate" approve >"$root/approved.json"
"$pilot" snapshot "$state" >"$root/snapshot.json"
digest="$(jq -er .digest "$root/snapshot.json")"
"$pilot" restore "$state" "$digest"
"$pilot" restore "$state" "$digest"
"$pilot" check "$state"
"$pilot" drain "$state"
```

Confrontare `git status --porcelain`, branch e indice prima e dopo
l'approvazione. La ref privata è `runs[0].recordedRef` in `approved.json`.
Verificare che Git la risolva allo SHA approvato e mostri una sola voce
di reflog. Calcolare il digest del `manifest.json` e verificare la ref nelle
due copie bare. Per un rifiuto, ripetere il ripristino con un pack trattenuto
su una copia temporanea e controllare che il numero di copie storiche resti
uguale. Usare [Pilot](../../crates/pilot/PORTING.md) per prerequisiti e
[misure](PERFORMANCE.md) per risultati di altri profili sintetici.

### Verifica Rust con ricevuta trattenuta

La regressione `standalone_check_is_single_use` della suite
`forgecrade-pilot` è passata su Linux. Una prova separata con il comando
compilato ha aperto un breve lock di scrittura SQLite sul solo database
sintetico dopo la prenotazione. Il runner ha scritto la ricevuta e il
processo `check` ha ricevuto SIGTERM con il risultato ancora assente
dal journal. Mentre il lock tratteneva la conferma, una seconda invocazione
di `run` è stata rifiutata, `audit` ha letto lo stato `checking` e
`drain` è rimasto in attesa. Al rilascio del lock, `check` e `drain`
sono terminati con esito positivo e lo stesso risultato. Una ripetizione
di `check` ha restituito l'audit invariato. Si contano una prenotazione,
una conferma con esito `passed` e nessuna ricevuta residua. Il gate
del caso precedente e la ref privata restano separati dal controllo.

### Campionare il registro legacy senza browser

Salvare il listato come `pilot-direct.mjs` accanto al `package.json` della
copia legacy compilata. Eseguire `node pilot-direct.mjs "$root/legacy-trial"`
tre volte con directory nuove. Sul lato Rust usare un nuovo Pilot a ogni
invocazione e leggere `launch.at` e `gate.at` dagli eventi di `run`.
Il listato usa la toolchain storica soltanto per misurare la baseline.

<details>
<summary>Listato di confronto diretto</summary>

```js
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { initializePilot, pilotLocal, PilotProjects, pilotReport } from './apps/local/dist/pilot.js'
import { pilotBase, pilotBranch } from './apps/local/dist/pilot-base.js'
import { cases, criterion, seedText } from './apps/local/dist/tests/release-fixture.js'
import { Store } from './packages/store/dist/index.js'
process.umask(0o077)
const root = process.argv[2]
mkdirSync(root, { mode: 0o700 })
const state = join(root, 'state')
initializePilot(state)
const local = pilotLocal(state, root)
const repo = join(local.root, 'Pilot')
const sample = seedText(repo, true)
writeFileSync(join(repo, 'index.mjs'), '// draft\n')
writeFileSync(join(repo, 'notes.txt'), 'notes\n', { flag: 'wx' })
const before = sample.snapshot()
const store = new Store(join(state, 'state.sqlite'))
const service = new PilotProjects(store.projects, local, new AbortController().signal)
try {
  const { id: project } = await service.register({ name: 'Pilot', key: randomUUID(), root: local.scope })
  const current = () => store.projects.read(local.scope, project).state
  const scope = () => ({ project, version: current().version, key: randomUUID() })
  const example = cases[2]
  await service.command(project, { ...scope(), action: 'configure', profile: 'test' })
  const cmd = {
    ...scope(), action: 'start', branch: pilotBranch, sha: pilotBase, profile: 'test',
    request: example.request, criteria: criterion(example), question: '', priority: 'normal', seconds: 15,
  }
  await service.command(project, cmd)
  const run = cmd.key
  const files = ['index.mjs', 'index.test.mjs']
  await service.command(project, { ...scope(), action: 'suggest', run, sha: pilotBase, mode: 'local', files })
  await service.wait()
  const plan = current().runs[0]
  assert.ok(plan?.planning?.digest)
  const confirmation = { attempt: plan.planning.id, digest: plan.planning.digest, selection: plan.selection }
  const launched = performance.now()
  await service.command(project, {
    ...scope(), action: 'launch', run, sha: pilotBase, mode: 'local', plan: plan.proposal, confirmation,
  })
  await service.wait()
  const startupToGateMs = Math.round(performance.now() - launched)
  const atGate = pilotReport(state, local).runs[0]
  assert.equal(atGate.status, 'gate')
  assert.equal(atGate.attempts.length, 4)
  assert.equal(atGate.seconds, 15)
  const launch = atGate.audit.find((e) => e.event === 'launch')
  const gate = atGate.audit.find((e) => e.event === 'gate')
  const privateRepo = join(state, 'workflows', run, 'repo')
  const inspect = (...args) => sample.git('-C', privateRepo, ...args)
  assert.equal(inspect('diff', '--name-only', pilotBase, atGate.candidate), 'index.mjs\nindex.test.mjs\n')
  for (const file of files) writeFileSync(join(root, file), inspect('show', atGate.candidate + ':' + file))
  assert.equal(pilotReport(state, local).runs[0].candidate, atGate.candidate)
  assert.equal(sample.snapshot(), before)
  console.log(JSON.stringify({ startupToGateMs, launchAt: launch.at, gateAt: gate.at, launchToGateMs: gate.at - launch.at,
    qaMs: atGate.attempts.find((a) => a.role === 'qa').durationMs,
    tree: inspect('show', '-s', '--format=%T', atGate.candidate).trim() }))
} finally {
  await service.wait()
  store.close()
}
```

</details>
## Confronto delle tre coppie Testo

Il 15 dicembre 2026 la prova aggiuntiva sul desktop release di `3010672` ha usato il client Rust e il servizio della baseline. Per ciascun caso creare due repository indipendenti tramite `seedText` da `apps/local/dist/tests/release-fixture.js` della baseline compilata. Tutte le basi hanno branch `main`, nessun remoto e commit `de44a17784578631d0deeeea1e24f71eb9ab6220`. Per ciascun elemento di `cases` registrare, configurare il profilo Test, inviare lo stesso testo con `criterion(case)` e budget di 15 secondi, richiedere il suggerimento e confermare la selezione con il digest ricevuto. Al gate leggere `index.mjs` con `git show` dalla base e dallo SHA candidato del repository di lavoro. Applicare `score` della stessa fixture ai due contenuti.

| Caso | Base | Legacy | Rust | Albero Git candidato di entrambe le versioni |
| --- | ---: | ---: | ---: | --- |
| Bordi | 4/8 | 8/8 | 8/8 | `31484adf8e46ae0f63b1a3945d89e54b0e8de97f` |
| Minuscole | 3/8 | 8/8 | 8/8 | `329b774eadc883e989a78c6186cd5ea0222aa6f4` |
| Maiuscole | 3/8 | 8/8 | 8/8 | `8b93e2469a0fc48b751305849adae201ffc0290e` |

Per ogni coppia `index.mjs` e `index.test.mjs` coincidono byte per byte. I sei commit hanno i due genitori ordinati di modulo e test. I dodici checkout QA e review puntano al rispettivo candidato. Tutte le suite prodotte accettano il candidato e falliscono due casi su tre sulla base. Alla riapertura Rust conserva gate, tentativi e diff. Il checkout di partenza conserva branch, indice, contenuti e SHA. Non si sono create ref di consegna in questa prova.
