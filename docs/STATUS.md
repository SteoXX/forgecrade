# Forgecrade · Stato M0

**12 dicembre 2026 · In attesa di review.** M1 non è avviata. La prova locale copre un percorso con runtime T3 reale e provider sintetico. Per repository reali o inferenza remota servono ulteriori verifiche e autorizzazioni.

| Area        | Verifica locale                                                                        | Risultato                                                                                                                                            |
| ----------- | -------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| Runtime     | [T3 Code 0.1.16](M0.md) su Linux x64, namespace isolato                                | Un solo task e una scrittura dopo ricevuta scartata e riavvio. Domanda Labs e checkpoint recuperati. Annullamento di un workflow separato in attesa. |
| Concorrenza | Prova estesa con provider deterministico                                               | Due turni sovrapposti su worktree distinti, review sullo SHA esatto e fallimento indotto senza artefatto.                                            |
| Prototipi   | Node 22.22.1, pnpm 11.25.0, TypeScript 5.9.3, React 19.3.1, Vite 8.4.2, Tailwind 4.3.5 | Typecheck strict del client, degli strumenti e dell’adapter Node, formattazione e build superati. Il workflow Labs è caricato da T3.                 |
| Browser     | Chrome 158.0.8127.36, Playwright CLI 0.1.26, Playwright Test 1.66.0 e axe 4.14.1       | 12 test superati anche da una copia pulita del candidato con dipendenze da lockfile. Due scenari di cattura generano 20 PNG locali.                  |

La suite confronta desktop 1440 × 900 e mobile emulato 390 × 844. Controlla il percorso coda → dettaglio → approvazione simulata, gli artifact, l’uso della tastiera, il ritorno del focus, la ricerca, la pausa, lo stato vuoto, l’errore e la ripresa. Verifica nomi accessibili e contrasto con axe, entrambi i temi, movimento ridotto e overflow a 13 larghezze tra 320 e 1440 px. I test automatizzati non certificano la conformità WCAG. Restano da verificare lettori di schermo, dispositivi fisici e altri motori browser.

L’[ADR-001](ADR-001.md) propone il runtime separato e la CLI pubblica. Il limite prioritario è la modalità di accesso del thread. MCP con OAuth, provider reali, arresto durante una scrittura e permessi minimi restano da provare. Per proseguire servono review del candidato M0 e approvazione del [piano M1](M1-PLAN.md).
