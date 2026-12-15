# Misure della migrazione

## Protocollo motore e SQLite

Il [banco Rust](../../crates/application/examples/measure.rs) usa il registro di
produzione e il [corpus di parità](../../crates/domain/tests/fixtures/README.md).
Ogni round crea database SQLite e directory temporanee. Usa un solo thread per
le misure. Il primo round è di riscaldamento e viene escluso. I risultati sono
la mediana e l'intervallo min–max di nove campioni. Ogni campione divide il
tempo del gruppo per il numero di operazioni. Il throughput dichiarato è il
reciproco della latenza mediana.

Eseguire da un checkout Rust. Per esempio, usare la directory di build
ignorata come area temporanea sul disco del progetto.

```sh
mkdir -p target
TMPDIR="$PWD/target" cargo run --release --locked -p forgecrade-application --example measure
```

| Misura | Operazioni per round | Confine cronometrato |
| --- | ---: | --- |
| Append SQLite | 96 | Una transazione per richiesta con chiave univoca, validazione e replay. Parte da 32 eventi, termina a 128. Esclude la preparazione delle richieste. |
| Lettura SQLite | 200 | Una proiezione completa dello stesso progetto con 128 richieste registrate. |
| Riapertura SQLite | 1 | Apertura del database già migrato e prima proiezione su 128 richieste. Esclude chiusura del processo e cache a freddo. |
| Recupero di una prenotazione Atlas | 1 | Riapertura di un journal con invio registrato e nessuna ricevuta. Verifica una sola transizione a pausa e nessun nuovo worktree. Esclude arresto forzato e durata del worker. |
| Replay del dominio | 7.900 | Replay dei 79 prefissi del corpus, ripetuto 100 volte. Il decoding JSON è fuori dal timer. |
| Coda dello scheduler | 4.000 | Calcolo dei task pronti su 40 proiezioni già rigiocate, ripetuto 100 volte. Include i casi senza task pronti. |

Il confronto usa la baseline `204c451cc65299db1721692c6fab1f063d06cfd9`.
SQLite, serializzazione, allocazione e configurazione del runtime differiscono
tra le implementazioni. La misura riguarda l'operazione osservata nel suo
ambiente, con la stessa sequenza sintetica. Nessuna richiesta a provider esterni,
lavoro agente, attesa di Git remoto o esecuzione del codice di un progetto entra
in questi numeri. Il calcolo dei task pronti misura una funzione del dominio,
senza concorrenti o dispatch. File system, cache e contesa cambiano la latenza
delle transazioni. Queste misure non stabiliscono prestazioni per altri host,
carichi concorrenti o registri più ampi.

### Risultati sullo stesso host

Campioni del 15 dicembre 2026 su Ubuntu 26.04, Linux x86_64, Ryzen 5 7600X
e file system ext4. Rust 1.99.1 con il profilo release e Node 22.22.1.
Entrambi i banchi sono stati eseguiti in sequenza sullo stesso file system,
con altre attività di sviluppo sul computer. I tempi indicano microsecondi
per operazione, con la mediana seguita dall'intervallo min–max.

| Misura | Legacy in µs | Rust in µs |
| --- | ---: | ---: |
| Append SQLite | 1.134,246 (1.100,378–1.211,791) | 943,320 (914,614–1.336,786) |
| Lettura SQLite | 587,393 (563,113–610,602) | 247,868 (240,316–292,506) |
| Riapertura SQLite | 868,017 (857,126–923,506) | 574,898 (530,368–788,647) |
| Recupero di una prenotazione Atlas | 1.756,044 (1.687,864–2.091,292) | 1.679,474 (1.613,994–8.839,626) |
| Replay del dominio | 14,124 (13,567–14,494) | 1,391 (1,290–1,641) |
| Coda dello scheduler | 0,233 (0,230–0,279) | 0,031 (0,030–0,046) |

Per il singolo writer SQLite il throughput mediano osservato è stato di 882
append/s nel legacy e 1.060 append/s in Rust. Per la lettura del progetto
sono state osservate 1.702 e 4.034 proiezioni/s. La coda dello scheduler
contiene pochi nodi per caso, con alcuni risultati vuoti. Il test di recupero
Rust ha mostrato una coda di latenza più alta in questa serie. Il tempo dei
processi agente, il ripristino da backup su altro host e la memoria sotto
carico richiedono misure dedicate.

### Riprodurre il riferimento legacy

In un checkout isolato della baseline, installare con
`pnpm install --frozen-lockfile` e compilare con `pnpm compile:node`. Salvare
il listato come `measure-migration.mjs` accanto al `package.json` legacy.
Eseguire `node measure-migration.mjs /percorso/project-histories.ndjson`
passando il [corpus Rust](../../crates/domain/tests/fixtures/project-histories.ndjson).
Impostare `TMPDIR` sullo stesso file system delle prove Rust. Il listato serve
solo a verificare la baseline con la sua toolchain storica.

<details>
<summary>Listato di misura per la baseline</summary>

```js
import { mkdtempSync, readFileSync, readdirSync, rmSync, mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { ProjectEvent, taskScope } from './packages/contracts/dist/index.js'
import { projectState, readyTasks } from './packages/domain/dist/index.js'
import { ToyPeer, ToyRepository } from './packages/runtime/dist/index.js'
import { Store } from './packages/store/dist/index.js'
import { TaskService } from './apps/local/dist/task.js'

const corpus = readFileSync(process.argv[2], 'utf8').trimEnd().split('\n').map(JSON.parse)
const [{ entry }, ...histories] = corpus
const prefixes = histories.flatMap(({ events }) => {
  const validated = events.map((event) => ProjectEvent.parse(event))
  return Array.from({ length: validated.length + 1 }, (_, index) => validated.slice(0, index))
})
const workflows = prefixes.flatMap((events) => projectState(entry, events).runs.filter((run) => run.workflow))
const arena = mkdtempSync(join(tmpdir(), 'forge-legacy-measure-'))
const root = '01'.repeat(32), identity = '02'.repeat(32), sha = 'a'.repeat(40)
const key = (n) => '00000000-0000-4000-8000-' + n.toString(16).padStart(12, '0')
const start = (project, version) => ({
  key: key(version), project, version, action: 'start', branch: 'main', sha, profile: 'intake',
  request: 'Synthetic formatter request', criteria: 'Verify an observable output',
  question: '', priority: 'normal', seconds: 5,
})
let sink = 0
const measure = (work, operations) => {
  const time = process.hrtime.bigint()
  work()
  return Number(process.hrtime.bigint() - time) / operations / 1e3
}
const samples = { sqlite_append: [], sqlite_read_projection: [], sqlite_reopen_projection: [],
  task_reopen_pause: [], domain_replay: [], scheduler_ready: [] }
try {
  for (let round = 0; round <= 9; round++) {
    const path = join(arena, 'round-' + round + '.sqlite')
    let store = new Store(path, () => 1)
    const project = store.projects.register(root, identity, { key: key(0), root, name: 'Synthetic' })
    const actions = Array.from({ length: 128 }, (_, i) => start(project, i + 1))
    for (const action of actions.slice(0, 32)) store.projects.command(root, action, () => {})
    const measured = actions.slice(32)
    const append = measure(() => {
      for (const action of measured) sink ^= store.projects.command(root, action, () => {}).version
    }, 96)
    const read = measure(() => {
      for (let i = 0; i < 200; i++) sink ^= store.projects.read(root, project).state.version
    }, 200)
    store.close()
    let projection
    const reopen = measure(() => {
      store = new Store(path, () => 1)
      projection = store.projects.read(root, project).state
    }, 1)
    if (projection.runs.length !== 128) throw new Error('incomplete replay')
    store.close()

    const task = join(arena, 'task-' + round + '.sqlite')
    const fixture = join(arena, 'toy-' + round)
    mkdirSync(fixture, { mode: 0o700 })
    store = new Store(task, () => 3)
    const repo = new ToyRepository(fixture)
    store.journal.command({ ...taskScope, op: 'register', key: 'measure-register' },
      () => ({ status: 'registered', baseSha: sha, runtime: 'fixture' }))
    store.journal.command({ ...taskScope, op: 'start', key: 'measure-start', baseSha: sha },
      () => ({ status: 'queued' }))
    store.journal.advance(2, () => ({ status: 'dispatched' }))
    store.close()
    const pause = measure(() => {
      store = new Store(task, () => 3)
      const service = new TaskService(store.journal, repo, new ToyPeer(repo))
      if (service.recover().events.at(-1)?.status !== 'paused') throw new Error('unexpected recovery')
    }, 1)
    store.close()
    if (readdirSync(fixture).length !== 0) throw new Error('unexpected dispatch')
    const replay = measure(() => {
      for (let i = 0; i < 100; i++)
        for (const events of prefixes) sink ^= projectState(entry, events).version
    }, 100 * prefixes.length)
    const ready = measure(() => {
      for (let i = 0; i < 100; i++)
        for (const run of workflows) sink ^= readyTasks(run).length
    }, 100 * workflows.length)
    if (round !== 0) {
      samples.sqlite_append.push(append)
      samples.sqlite_read_projection.push(read)
      samples.sqlite_reopen_projection.push(reopen)
      samples.task_reopen_pause.push(pause)
      samples.domain_replay.push(replay)
      samples.scheduler_ready.push(ready)
    }
  }
  for (const [label, raw] of Object.entries(samples)) {
    const values = raw.toSorted((a, b) => a - b)
    const median = values[4]
    const ms = (value) => value.toFixed(3)
    console.log(`${label} median_us=${ms(median)} min_us=${ms(values[0])} max_us=${ms(values.at(-1))} median_ops_per_s=${Math.round(1e6 / median)} rounds=${values.length}`)
  }
  console.log('projection sink', sink)
} finally {
  rmSync(arena, { recursive: true })
}
```

</details>

## Percorsi Pilot e scala

I due comandi, eseguiti sullo stesso host Linux e con tre directory di stato
temporanee per caso, coprono scenari sintetici. Il riferimento Node apre il
database prima del timer. La misura Rust include anche l'apertura iniziale del
registro. Le soste del sistema durante le build concorrenti non sono state
isolate. I valori riportano il tempo osservato di ciascun banco.

```sh
# Checkout legacy compilato con pnpm compile:node
node apps/local/dist/benchmark.js

# Checkout Rust
cargo run --release --locked -p forgecrade-pilot -- benchmark
cargo run --release --locked -p forgecrade-pilot -- scale
```

| Scenario | Legacy, mediana e min–max in ms | Rust, mediana e min–max in ms |
| --- | ---: | ---: |
| Atlas Toy, fino al diff verificato | 192 (189–197) | 907 (884–911) |
| Invoice, esecuzione della fixture | 1.361 (1.313–1.777) | 2.021 (2.018–2.023) |
| Invoice, budget di turni esaurito | 420 (380–446) | 475 (474–477) |

La prova Rust di scala M14 ha ricostruito la revisione fissata, con 1.029 file
tracciati, 32.768 record e 1.032 oggetti Git raggiungibili verificati. In
un'esecuzione il seed ha impiegato 97 ms e la verifica degli oggetti 33 ms.
La misura riguarda il catalogo sintetico. La qualifica completa del percorso
M14 e un confronto dei tempi M14 sullo stesso protocollo restano aperti.

## Avvio desktop e memoria

Tre esecuzioni del pacchetto Linux release di `8adcae1` da profili vuoti separati, su Xvfb a 1280 × 820 pixel e scala 1. Pacchetto di quella revisione, 12.308.788 byte. Il tempo va dalla creazione del processo al primo fotogramma con l'indicatore verde della dashboard Progetti, campionato ogni 25 ms più il tempo di acquisizione. La misura include l'apertura del registro. Il profilo di sistema e la cache del disco potrebbero essere già caldi.

| Misura | Campioni | Mediana |
| --- | --- | ---: |
| Apertura dashboard operativa, ms | 1.492, 1.206, 1.183 | 1.206 |
| RSS processo e discendenti a riposo, MiB | 660,8, 661,8, 661,8 | 661,8 |
| RSS massimo campionato dopo l'avvio di Invoice, MiB | 671,5, 678,0, 672,1 | 672,1 |

Dopo 800 ms di assestamento, la variazione di tempo CPU utente e kernel del gruppo in due secondi risultava inferiore alla risoluzione del campionamento. Non dimostra assenza di lavoro. I picchi derivano da circa 75 letture nei 4,2 secondi successivi al clic. La somma degli RSS può contare più volte pagine condivise tra processi WebKit. Nessun equivalente browser controllato per questi valori. Non è stato misurato un vantaggio globale di avvio o memoria.

## Pilot e Catalog

Il [confronto Pilot](PILOT-PARITY.md) iniziale ha rilevato la stessa struttura Git e un rallentamento nella finestra fra gli eventi di lancio e gate. La modifica `ad6f58b` legge integralmente la configurazione Linux standard della fixture a ogni controllo. Usa il parser Git per ogni altra configurazione. Il tracciamento di un esemplare per build ha registrato 558 e 393 invocazioni Git nel tratto interessato.

Tre ulteriori coppie release sullo stesso host dopo la modifica hanno prodotto ancora l'albero `8b93e2469a0fc48b751305849adae201ffc0290e` in entrambe le versioni. Tempi da lancio a gate in millisecondi, versione precedente 898, 887, 924 e Rust 2.608, 2.648, 2.700. Le mediane sono 898 e 2.648 ms. QA mediana 352 e 389 ms. Il percorso Rust resta più lento sul campione. Le misure hanno carico concorrente variabile.

`cargo run -p forgecrade-pilot --release --locked -- scale --offline` confronta il grafo sintetico con l'autore singolo su basi Catalog indipendenti. Entrambi hanno prodotto 1.024 pagine e superato 12 vettori su 12, con conferma positiva sul candidato e controllo negativo sulla base. Il braccio Forge registra una sola consegna. L'altro termina prima della pubblicazione. Non confrontare le durate come se entrambi eseguissero le stesse operazioni.
