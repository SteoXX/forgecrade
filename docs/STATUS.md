# Forgecrade · Stato delle milestone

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
