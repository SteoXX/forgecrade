---
name: factory-backend
description: Progetta, implementa, testa o rivedi il backend Node.js e TypeScript della factory. Usa per Fastify, contratti API ed eventi, adapter T3 Code e Git, persistenza, approvazioni, idempotenza e recupero dopo crash o riavvio.
---

# Backend della factory

Segui la [specifica](../../../docs/SPECIFICATION.md) §§2–4, 6–8 e 10. Consulta le [revisioni documentali Fastify e T3 Code](../../../docs/SKILL-SOURCES.md) prima di assumere una capability. Verifica la release effettiva del progetto. Le convenzioni di persistenza e approvazione qui sotto sono requisiti locali.

## Definisci i confini

- Usa TypeScript `strict`, ESM e `NodeNext` per Node. Applica le opzioni del §4, in particolare `noUncheckedIndexedAccess` ed `exactOptionalPropertyTypes`. Modella stati ed errori con union discriminate ed esaurisci i casi. Parti da `unknown` ai confini ed evita cast che aggirano la validazione.
- Mantieni il dominio indipendente da Fastify, DB e SDK. Separa DTO, entità e record persistiti. Inietta porte per runtime agente, Git, processi, persistenza e orologio. Implementa un adapter T3 e un fake deterministico. Per i processi usa argomenti separati, root canonica autorizzata, timeout e `AbortSignal`.
- Se usi Fastify, separa la factory dell'istanza da `listen()`. Registra route e plugin per ambito. Valida a runtime parametri, query, header rilevanti e body con schemi versionati del progetto. Controlla coercizioni e campi extra. Non compilare schemi forniti da utenti o repository.
- Dopo la validazione esegui controlli asincroni di accesso e policy, ad esempio in `preHandler`. Per le mutazioni verifica autenticazione, origine e protezione CSRF secondo il meccanismo usato. Limita l'ascolto al loopback per impostazione predefinita.
- Valida anche configurazione, payload persistiti, risposte CLI/MCP, eventi e DTO in uscita. Gli schemi di risposta Fastify delimitano i campi serializzati. Controlla separatamente gli invarianti di dominio. Blocca transizioni su dati sconosciuti o incompatibili. Restituisci errori stabili e redigi log, audit e SSE.

## Mantieni un solo responsabile per run

Usa le interfacce pubbliche T3 verificate sulla release fissata, con permessi minimi. Verifica comandi e opzioni di `t3 thread` e `t3 workflow` tramite help, oppure scopri gli strumenti MCP autorizzati. Niente endpoint interni o accesso al DB T3. I workflow Labs richiedono attivazione esplicita.

Lascia a T3 sessioni, checkpoint e scheduling dei workflow che gestisce. Conserva localmente policy, evidenze, audit e proiezioni riconciliabili. Registra la corrispondenza tra progetto, run, task, tentativo, workflow, thread, worktree e SHA. Non aprire un secondo agente o scheduler per recuperare un run incerto. Un fallback richiede una lacuna dimostrata e un passaggio di responsabilità esplicito.

## Autorizza prima dell'effetto

Applica la policy nel runner o adapter. Per azioni sensibili come push, PR, merge, deploy o aumento dei privilegi, richiedi una decisione umana esplicita. Vincolala a identità, progetto, run, tentativo, SHA, azione, comando o hash del diff, destinazione, rischio e scadenza. Registra autore, orario e decisione. Una domanda ritirata o senza risposta non concede permessi.

Ricontrolla i vincoli al momento dell'esecuzione. Rifiuta decisioni scadute, revocate o con contesto diverso. Un intervento manuale che cambia il lavoro invalida le evidenze e le approvazioni interessate. Associa il consumo dell'approvazione a una sola operazione logica in transazione.

## Recupera senza duplicare task o scritture

1. **Prima dell'invio** assegna una chiave stabile all'operazione logica, conservata tra retry e riavvii. Per create e decisioni vincola la chiave all'ambito autorizzato e all'impronta del payload. Con vincolo univoco e transazione registra intenzione, versione dello stato ed evento con sequenza monotona per run. A parità di chiave e payload restituisci stato o risultato già registrato. Respingi il riuso con payload diverso.
2. **Durante l'esecuzione** assegna l'intenzione a un solo esecutore tramite aggiornamento condizionale. Se gestisci worker locali, usa lease e fencing token per respingere scritture tardive. Verifica la proprietà prima dell'effetto. Se disponibile, passa la chiave anche al destinatario. In T3 `workflow start --key` deduplica gli avvii del workflow. Gestisci a parte ogni effetto dei passi che T3 può ritentare.
3. **Alla conferma** salva ID esterno, risultato, transizione ed evento in una transazione locale. Un timeout tra effetto e conferma lascia l'esito incerto. Una transazione locale da sola non rende atomica una chiamata esterna.
4. **Al riavvio** riconcilia intenzioni aperte con snapshot T3, processi, thread, worktree, commit e destinazione effettiva. Riaggancia i task attivi, registra gli effetti già avvenuti e verifica le evidenze prima di dichiarare successo. Una lease scaduta non dimostra che il lavoro sia cessato.
5. **Se l'esito è incerto**, sospendi e chiedi riconciliazione. Ritenta solo se l'assenza dell'effetto è verificata o il destinatario garantisce deduplicazione per la stessa chiave, sempre con permessi validi. Limita tentativi e backoff agli errori transitori. Su errori di autenticazione, quota o policy metti in pausa.
6. **Per gli eventi** deduplica per origine e ID, salva proiezione e cursore insieme e recupera uno snapshot in caso di lacune. Il buffer MCP ha retention limitata. Servi il replay SSE da eventi locali durevoli con `Last-Event-ID` e verifica l'accesso al run.

## Prova gli invarianti

- Usa `await fastify.inject({ method, url, headers, payload })` sull'istanza con le dipendenze di test, senza aprire porte. Chiudi con `await fastify.close()` nel teardown. Verifica status, corpo, campi esclusi, eventi e chiamate all'adapter.
- Copri input malformato, accesso tra progetti, approvazione assente, scaduta o invalidata e stessa chiave con payload diverso. Per ogni rifiuto verifica zero effetti esterni.
- Con DB temporaneo reale e fake che conserva gli effetti tra riavvii, invia due richieste concorrenti equivalenti. Simula crash prima dell'invio, dopo l'effetto ma prima della conferma e dopo il commit locale. Ricrea l'istanza sullo stesso DB. Verifica un solo task, una sola scrittura effettiva e un solo evento per transizione, oppure pausa senza reinvio se l'esito resta ignoto.
- Prova anche replay duplicato, cursore perso, worker obsoleto e cancellazione durante un comando. Per Git usa un repository temporaneo. Mantieni i test nella repo e separa gli smoke test reali, che richiedono autorizzazione.
