# Piano M1 · Fondazioni di Forgecrade

**Piano di riferimento.** La review M0 è conclusa. Per il candidato e i limiti verificati consulta la [guida M1](M1.md). Per la parte di integrazione vedi [ADR-001](ADR-001.md) e le [prove di M0](M0.md). I prototipi restano una superficie di confronto con dati sintetici.

## Decisioni prima dell’implementazione

- Confermare la CLI T3 con versione e digest fissati come primo adapter. Tenere Labs opzionale. Valutare MCP solo per una necessità concreta e con OAuth e scope autorizzati.
- Verificare come limitare i privilegi dei thread. Impedire l’uso su repository reali finché il controllo di accesso non è provato. Nessuna autorizzazione implicita a provider reali, pubblicazione o operazioni remote.
- Decidere quali operazioni servono al client. Se richiedono un’API, usare Fastify su loopback con autenticazione locale e protezione delle mutazioni. Confermare SQLite per la persistenza locale del prodotto con proprietario unico.

## Ordine di lavoro e criteri di accettazione

| Passo                  | Dipende da      | Consegna e verifica                                                                                                                                                                                                                                                 |
| ---------------------- | --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1. Workspace           | Approvazione M0 | Separare client, dominio, contratti, persistenza e adapter in un workspace pnpm. Configurazioni TypeScript strict per Node e browser. Checkout pulito con lint, typecheck, test e build riproducibili.                                                              |
| 2. Contratti e policy  | 1               | Definire stati, comandi, decisioni e identificativi. Validazione a runtime degli input e degli snapshot. Rifiutare transizioni illegali e approvazioni scadute o legate a un altro SHA.                                                                             |
| 3. Persistenza e audit | 2               | Migrazioni ripetibili, intenzione univoca per operazione, hash del payload, evento e stato nella stessa transazione. Due richieste equivalenti producono un solo effetto. Stessa chiave con payload diverso viene respinta.                                         |
| 4. Adapter T3          | 2, 3            | Verificare capability all’avvio e tenere un fake deterministico per la suite. Riconciliare gli ID dopo una perdita di connessione. Se l’effetto è ambiguo sospendere senza rilancio. Provare interruzione durante la scrittura, errore e cancellazione con fixture. |
| 5. Interfaccia locale  | 2, 3, 4         | Esporre solo operazioni verificate. Se serve Fastify, coprire letture e mutazioni con `fastify.inject()` e test di isolamento tra progetti. Chiudere le istanze nel teardown.                                                                                       |
| 6. Shell della console | 2, 5            | Collegare una vista di sola lettura alla proiezione della fixture. Distinguere le simulazioni dai dati del runtime. E2E su desktop e mobile con riconnessione, annuncio di stato e focus conservato.                                                                |

## Uscita da M1

Rieseguire su checkout pulito installazione dal lockfile, migrazioni, suite deterministica e build. Dimostrare recovery e controlli negativi, con evidenze redatte. Rivedere i permessi e il comportamento su Linux e macOS prima di estendere il perimetro. La vertical slice end-to-end con provider reale richiede una decisione separata sul costo e sui dati consentiti.
