# ForgeCrade · Stato delle milestone

## 15 dicembre 2026 · Migrazione Rust Desktop

La [PR 32](https://github.com/SteoXX/forgecrade/pull/32) migra la base `204c451` sul branch `rewrite/rust-desktop`. È in bozza. Il [rapporto](migration/FINAL-REPORT.md), la [matrice funzionale](migration/PARITY-MATRIX.md) e i [risultati per sistema](migration/PLATFORM-MATRIX.md) distinguono verifiche concluse e lavoro aperto. Per compilare e provare il desktop usare [Build](BUILD.md) e [Testing](TESTING.md).

M15 è l'ultima milestone integrata per intero. M16 rimane nel backlog. Per M17 sono integrate #20, #21 e #22 fino alla QA del candidato. La [PR 31](https://github.com/SteoXX/forgecrade/pull/31) relativa a #23 è separata. Il porting preserva queste dipendenze. Prima di riprendere la roadmap leggere [checkpoint](migration/PRE-MIGRATION-CHECKPOINT.md) e [istruzioni di ripresa](migration/RESUME-DEVELOPMENT.md).

## Storico della versione web

Le sezioni successive e i documenti M0–M17, LOCAL-T3, BENCHMARK e PRODUCTION descrivono l'implementazione precedente. Comandi, percorsi e risultati sperimentali si riferiscono alle rispettive revisioni. Le qualifiche live storiche non si trasferiscono al desktop.

## Base di pianificazione · 14 dicembre 2026

[Roadmap M17–M24](ROADMAP.md) · [Tre workflow](WORKFLOWS.md) · [Piano M17](M17-PLAN.md) · [Ripresa](ORCHESTRATOR.md)

Revisione esaminata [e29baa3](https://github.com/SteoXX/forgecrade/commit/e29baa3a8c42500838170ca4c29861c836853844), successiva a [M13](https://github.com/SteoXX/forgecrade/pull/17), [M14](https://github.com/SteoXX/forgecrade/pull/18) e [M15](https://github.com/SteoXX/forgecrade/pull/19). M16 rimane nel backlog. Il candidato 1.0.0-rc.1 resta circoscritto a Linux x64 su host fidato. Le prove storiche sotto sono quelle documentate per il rispettivo profilo, senza nuova esecuzione in fase di pianificazione.

| Livello                                   | Evidenza e limite                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| ----------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Implementato e provato con provider reale | [Invoice Toy](LOCAL-T3.md) ha raggiunto una ref privata con T3 e Codex su dati sintetici. [M13](PRODUCTION.md) ha recuperato una risposta trattenuta senza nuovo invio nella prova riportata nella PR. Quota e rate limit erano simulati. Nessuna estensione automatica alla revisione corrente.                                                                                                                                                                         |
| Implementato e verificato con fixture     | [M15](M15.md) usa Dashboard, SQLite, Git, runner isolato e riavvio reali, con ruoli deterministici. [M8](M8.md), [M9](M9.md) e [M11b](M11b.md) coprono piano Testo, storico e correzioni circoscritte. Il ripristino storico non riattiva sessioni.                                                                                                                                                                                                                      |
| Implementato parzialmente                 | [M7](M7.md) registra progetti e richieste. [WorkPlan](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/packages/contracts/src/workflow.ts) ammette 4–5 nodi predefiniti e due coppie di file. [Il dominio](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/packages/domain/src/workflow.ts) compone quattro trasformazioni di testo, [il suggeritore](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/suggestion.ts) restringe ulteriormente la proposta. [Invoice](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/packages/contracts/src/plan.ts) ha un altro grafo chiuso. Scheduling, test, review e consegna esistono per questi profili. |
| Solo progettato                           | [Workflow completi](WORKFLOWS.md), selezione versionata del contesto, routing comparativo, adapter diretto generalista come alternativa condizionale e qualifica multipiattaforma nativa.                                                                                                                                                                                                                                                                                |
| Assente nel prodotto esaminato            | Catena generale da specifica esistente a PR, diagnosi autonoma in sola lettura seguita da un fix opzionale, percorso da progetto vuoto, misura completa del costo per consegna contro Codex nativo. Nessuna qualifica di produzione generalista.                                                                                                                                                                                                                         |

**Efficacia.** [M11](M11.md) ha completato tre casi offline e una consegna reale su tre. Il confronto singolo usava T3 sul solo modulo. [M14](M14.md) ha una coppia reale storica su `7bbfb2a`, con 1.029 file ma due modificati, vincoli diversi e secondo braccio condizionato al successo del primo. La successiva verifica degli oggetti è fuori da quella prova. Mancano evidenze di vantaggio su Codex nativo, tempi per accettato comparabili e consumi completi.

**CI.** [Local fixture checks 49318208725](https://github.com/SteoXX/forgecrade/actions/runs/49318208725) riuscita su `e29baa3`. Il [workflow](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/.github/workflows/check.yml) installa da lockfile, migra due volte e usa `pnpm check`. Nel log, schema v5 due volte, suite Node da 5 e 12 test interamente verdi, suite locale 215 passati su 231 e 16 saltati, Playwright 60 passati e 24 saltati. Almeno 15 esclusioni Node indicano Bubblewrap o namespace. Consultare [test del workflow](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/tests/work.test.ts), [pilot](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/tests/pilot.test.ts) e [browser](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/tests/work.spec.ts). Gli smoke separati e i gate saltati richiedono riscontri propri. Le sezioni storiche seguenti mantengono il contesto della rispettiva milestone.

## M13–M16 · Preparazione alla produzione

La [roadmap e la procedura M13](PRODUCTION.md) distinguono affidabilità, prove su scala, controlli operativi e backlog nativo. Il rilascio rimane un candidato locale Linux x64.

## M11b e M12 · Integrate

[QA e diagnostica](M11b.md) e [preflight del motore Linux](M12.md) integrati. La qualifica desktop di Windows e macOS rimane aperta.

## M11 · Benchmark iniziale

La [qualificazione Linux](M11.md) copre installazione offline, prerequisiti, Dashboard e confronto limitato con un turno Codex. Tre casi completi con peer, uno su tre con esecuzione reale. Due sospensioni richiedono diagnosi. macOS non qualificato.

## M6–M10 · Integrate

[Minutes](M6.md) ha introdotto la consegna su SHA esatto. [Progetti Git](M7.md) gestisce richieste e profili, il [profilo Testo](M8.md) compone piani vincolati e il [recupero locale](M9.md) conserva lo storico verificabile. La [Dashboard](M10.md) riunisce pianificazione, evidenze e decisioni.

## M5 · Integrata

La [beta locale](M5.md) riunisce task e piano sintetici. Comprende verifica del diff, decisioni locali, registro filtrato e misure dei tre casi riproducibili. Le operazioni di controllo e ripresa del piano restano nella CLI.

## M4 · Integrata

La [guida M4](M4.md) documenta lease, limiti, pausa, cancellazione e ripristino SQLite. Il banco Linux ha verificato la ripresa del planner sintetico in otto punti, dalla preparazione del repository fino alla creazione del riferimento di integrazione. La ricostruzione dopo approvazione preserva l’inventario Git originale. La CLI isolata ha verificato anche pausa, ripresa, cancellazione e audit. Con riscontri parziali il lavoro resta sospeso. Il ripristino confronta gli stati M1, M2 e M3 su copie temporanee. La verifica riguarda un singolo host e non estende le prove T3 precedenti.

## M3 · Integrata

La [guida M3](M3.md) descrive il piano a quattro moduli, i worker sintetici e la decisione sul riferimento Git privato della fixture. Il conflitto preserva entrambe le versioni. Il percorso M3 non avvia T3.

## M2 · Integrata

La [guida M2](M2.md) distingue il flusso browser con peer deterministico dalla prova isolata con T3 e provider sintetico. La decisione riguarda il solo registro locale.

## M1 · Integrata

La [guida M1](M1.md) descrive i pacchetti, la CLI locale e la console di sola lettura. La fixture usa SQLite e un peer sintetico. Il lettore è stato verificato separatamente sulle risposte pubbliche di T3 v0.1.16 prima e dopo un riavvio controllato. La suite locale comprende 23 test Node M1, 5 controlli del banco di prova M0 e 24 test Playwright. Le prove del candidato locale sono distinte dai controlli CI della PR. Nessuna autorizzazione a inferenza reale o uso di repository esterni.

## M0 · Integrata

**12 dicembre 2026 · PR #1 unita dopo review.** La prova locale copre un percorso con runtime T3 reale e provider sintetico. Per repository reali o inferenza remota servono ulteriori verifiche e autorizzazioni.

| Area        | Verifica locale                                                                        | Risultato                                                                                                                                            |
| ----------- | -------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| Runtime     | [T3 Code 0.1.16](M0.md) su Linux x64, namespace isolato                                | Un solo task e una scrittura dopo ricevuta scartata e riavvio. Domanda Labs e checkpoint recuperati. Annullamento di un workflow separato in attesa. |
| Concorrenza | Prova estesa con provider deterministico                                               | Due turni sovrapposti su worktree distinti, review sullo SHA esatto e fallimento indotto senza artefatto.                                            |
| Prototipi   | Node 22.22.1, pnpm 11.25.0, TypeScript 5.9.3, React 19.3.1, Vite 8.4.2, Tailwind 4.3.5 | Typecheck strict del client, degli strumenti e dell’adapter Node, formattazione e build superati. Il workflow Labs è caricato da T3.                 |
| Browser     | Chrome 158.0.8127.36, Playwright CLI 0.1.26, Playwright Test 1.66.0 e axe 4.14.1       | 18 test Playwright e 5 test del codice di verifica superati con dipendenze da lockfile. Due scenari di cattura generano 20 PNG locali.               |

La suite confronta desktop 1440 × 900 e mobile emulato 390 × 844. Controlla il percorso coda → dettaglio → approvazione simulata, gli artifact, l’uso della tastiera, il focus sulle decisioni anche con viewport alta 380 px, la navigazione da tastiera senza alterare la cronologia, il ritorno da una run scaduta, la ricerca, la pausa, lo stato vuoto, l’errore e la ripresa. Verifica nomi accessibili e contrasto con axe, entrambi i temi, movimento ridotto e overflow a 13 larghezze tra 320 e 1440 px. I test automatizzati non certificano la conformità WCAG. Restano da verificare lettori di schermo, dispositivi fisici e altri motori browser.

L’[ADR-001](ADR-001.md) propone il runtime separato e la CLI pubblica. Il peer ha osservato un solo turno nella prova di riavvio del thread. La persistenza della sessione provider non è dimostrata. Il limite prioritario è la modalità di accesso del thread. MCP con OAuth, provider reali, arresto durante una scrittura e permessi minimi restano da provare. Il [piano M1](M1-PLAN.md) descrive i criteri delle fondazioni locali.
