# M17 v1 · Una feature multi-modulo con prova di riuso

[Milestone e stato su GitHub](https://github.com/SteoXX/forgecrade/milestone/1) · [Regole comuni](WORKFLOWS.md#regole-comuni) · [Protocollo di misura](BENCHMARK.md) · [Runtime](ADR-002.md)

**Risultato atteso.** Da una richiesta testuale su un progetto sintetico già funzionante, ottenere via CLI locale una preview, un candidato verificato e, dopo decisione, una sola ref privata. Ripetere per una richiesta diversa con lo stesso eseguibile. Linux x64, un operatore, repository nuovi senza remoti. Nessuna modifica al pilot M15 o alle autorizzazioni esistenti. Il nome “general-purpose” resta un obiettivo più ampio della qualifica M17.

## Caso Coda

Repository Git deterministico Node 22 ESM, senza dipendenze di rete. Una CLI legge da stdin un array JSON di lavori validi con `id` stringa univoca, `owner` stringa, `status` tra `open` e `done`, `minutes` intero non negativo, somme entro il limite sicuro. La base stampa gli ID, uno per riga, in ordine di ingresso. Preservare i byte senza argomenti, incluso input vuoto `[]` senza output. La base ha test verdi. Separare entry point, selezione, aggregazione e test. Per il raccordo fra A e B usare nella fixture `node cli.mjs`, `src/select.mjs`, `src/summary.mjs` e i corrispondenti `test/{cli,select,summary}.test.mjs`. Dichiararli solo nel manifest di prova. Nessun requisito su dati malformati fuori dal dominio fissato.

| Caso              | Brief e comportamento da verificare                                                                                                                                                                                       |
| ----------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Q1, principale    | Aggiungere `--status open` e `--status done`. Emettere un oggetto JSON con `ids` nell'ordine originario e `minutes` pari alla somma filtrata. Se il filtro non trova corrispondenze, restituire `{"ids":[],"minutes":0}`. |
| Q2, trasferimento | Partire dalla **stessa base**, indipendentemente da Q1. Aggiungere `--owner NAME` con confronto esatto sensibile alle maiuscole. Restituire i conteggi `{"open":n,"done":m}` relativi al proprietario, zeri se assente.   |

Entrambe le opzioni richiedono un unico valore non vuoto. Flag sconosciuto, argomenti extra, valore mancante o stato non ammesso danno exit 2, stdout vuoto e diagnostica stabile `usage` con newline su stderr. Successo con exit 0 e stderr vuoto. Confrontare JSON per valore e chiavi esatte. Per `a/open/3/Lia`, `b/done/5/Lia`, `c/open/0/Teo` Q1 open dà `{"ids":["a","c"],"minutes":3}`, Q2 Lia dà `{"open":1,"done":1}`. Coprire anche ordine non alfabetico, zero, ripetizioni del proprietario, input vuoto e assenza di match.

**Prova di trasferimento.** Congelare binario e template prima di Q2. Possono cambiare soltanto brief, manifest del caso, criteri, piano, risposte del peer di test e oracolo. Vietati switch su nomi dei casi, patch risolutive, selezioni di file fisse o risposta attesa nei prompt di produzione. Un peer può riprodurre patch prefissate esclusivamente nel banco di prova. Il peer dimostra il percorso, la capacità di ragionamento richiede F.

## Contratto di raccordo v1

Nomi logici, da proiettare sui contratti esistenti compatibili. Evitare tabelle o servizi uno per tipo. A usa record di prova autonomi, B possiede le eventuali definizioni applicative. C confronta le serializzazioni prima di abilitare l'esecuzione.

| Record                | Minimo verificabile                                                                                                                                                                                                                                                                                                                                                   |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| CaseV1                | `{version:1,caseId,baseSha,briefDigest,suiteDigest,environmentDigest}`. Il brief include criteri con ID stabili e vincoli. Manifest fidato separato con file ammissibili, comandi identificati, timeout e limiti. Il digest della suite identifica il manifest con le impronte delle due suite, visibile e sigillata. L'oracolo resta fuori dalla vista degli autori. |
| PlanV1                | `{version:1,runId,revision,case,policyDigest,limits,nodes}`. Nodo `{id,needs,reads,writes,criteria,checkIds}`. Conservare proposta grezza solo se autorizzata in privato. La preview mostra ordine, aree, budget e digest del piano.                                                                                                                                  |
| AttemptV1             | `{runId,revision,nodeId,attemptId,inputSha,parentShas,contextDigest,runtime,status}`, con intento, chiave logica, ricevuta, eventuale SHA risultante e identità del thread. Distingue padre assente, errore e risultato ignoto.                                                                                                                                       |
| CheckV1               | `{version:1,caseId,candidateSha,suiteDigest,checkId,status,exitCode,passed,total,durationMs,reason}`. Stati `pass/fail/timeout/error/skipped`. Il campo `reason` è nullo in caso di successo. Conteggi, durata ed exit non osservati sono null con motivo. La ricevuta identifica la singola suite effettivamente eseguita.                                           |
| ReviewV1 e DecisionV1 | Review con tentativo distinto, SHA, criteri coperti, verdetto e finding. Decisione con identità operatore, progetto, run, revisione, tentativo, SHA, digest di diff e prove, azione, destinazione, scadenza, esito e consumo.                                                                                                                                         |

SHA Git completi a 40 cifre esadecimali in queste fixture SHA-1. Digest SHA-256 esadecimali minuscoli sui byte UTF-8 dei file congelati. Per oggetti generati usare JSON compatto, chiavi ASCII ordinate ricorsivamente, array in ordine dichiarato, interi sicuri, nessun newline finale. Identificatori non vuoti univoci nel rispettivo ambito. Rifiutare campi extra, duplicati e versioni sconosciute. File relativi canonici, niente glob, link o percorsi esterni. Regole, dati e output del modello non espandono permessi.

**Esempio Q1.** Il manifest espone i controlli visibili `unit` e `cli` con comandi fissi e test mirati. Il piano può proporre `select` e `sum` senza predecessori, ciascuno sul proprio modulo e relativo test. Il nodo `wire` dipende da entrambi, legge i due moduli e modifica solo CLI e test CLI. Un contratto non ancora fissato tra i moduli richiede prima una decisione sulla firma o una sequenza lineare. QA aggregata, review, decisione e verificatore sigillato sono imposti dall'esterno del grafo proposto. Il planner non può ometterli. In Q2 verificare una proposta con ID, dipendenze e criterio diversi.

**Interazione.** La CLI deve consentire almeno di produrre e rileggere una preview per ID, confermarne il digest, osservare stato e prove, fermare o riconciliare il tentativo e decidere sullo SHA esatto. Non esporre comandi shell liberi. B documenta i comandi effettivi della preview, C e D completano le istruzioni nel runbook di qualifica. Fissare un formato di risposta discriminato per proposta, domanda, rifiuto e risultato con riferimenti alle ricevute. Una CLI è sufficiente per questa prima slice.

## Dipendenze tecniche

`A + B → C → D → E → F`. Gli archi operativi sono le dipendenze native su GitHub. I riferimenti sotto spiegano i punti di integrazione. AFK indica lavoro tecnico autonomo entro l'incarico ricevuto. HITL richiede una decisione ulteriore.

### A · [#20](https://github.com/SteoXX/forgecrade/issues/20) · AFK

Possiede il generatore e il verificatore in una nuova area di `apps/local/src/tests/`. Partire dal precedente [catalog-check](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/tests/catalog-check.ts). Fissare identità e date Git, confrontare due estrazioni, oracolo esterno e suite legacy. Controlli positivi e negativi su copie isolate, compreso un risultato plausibile che sbaglia l'ordine. Provare l'aggregazione con fallimento e zero accettati. Consegnare manifest e istruzioni ripetibili senza provider. Nessuna modifica ai contratti di produzione.

### B · [#21](https://github.com/SteoXX/forgecrade/issues/21) · AFK

Possiede preview CLI, validazione e journal. Usare stub conformi alla tabella, senza importare A. Partire da [proposta](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/suggestion.ts), [contratti](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/packages/contracts/src/workflow.ts), [dominio](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/packages/domain/src/workflow.ts) e [registro](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/packages/store/src/projects.ts). Da brief e inventario selezionato il planner in sola lettura risponde con proposta oppure domanda. Verificare criteri coperti, nodi raggiungibili, aciclicità, predecessori, insiemi di lettura/scrittura, profilo e budget. Rifiutare conflitti non ordinati prima di prenotare worker. Provare due topologie, preview identica dopo restart, drift, input ostile e replay dei profili storici. Nessun rinnovo implicito della proposta.

### C · [#22](https://github.com/SteoXX/forgecrade/issues/22) · AFK

Integrare entrambi i predecessori su una base comune. Riutilizzare [Workflows](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/workflow.ts), [WorkGit](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/work-git.ts) e [runner](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/packages/runtime/src/node-check.ts) dove gli invarianti coincidono. Avvio esplicito sul digest autorizzato. Su Q1 fissare prima le firme dei moduli. Selezione e aggregazione in due worktree indipendenti con test disgiunti, poi cablaggio CLI sui due commit verificati. Su Q2 provare anche una sequenza lineare. QA sull'aggregato, nessuna ref di consegna in C.

Tetto iniziale di due autori, una build pesante, tre nodi produttivi, due correzioni condivise, nove tentativi di agente inclusi planner e review. Massimo 180 s per pianificare, 720 s per l'esecuzione dopo conferma, gate locale di 15 minuti. Contare anche errori, riavvii e review successive senza azzerare i limiti. Arrestare nuovi invii al primo limite. Registrare durata reale di arresto. Prima di ogni effetto persistere intento e proprietario. Provare collisione, padre fallito, due lanci equivalenti, stop, timeout e conferma mancante. Sospendere senza reinvio se l'esito è ignoto.

### D · [#23](https://github.com/SteoXX/forgecrade/issues/23) · AFK

Estendere i casi di [work.test](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/tests/work.test.ts) e [pilot.test](https://github.com/SteoXX/forgecrade/blob/204c451cc65299db1721692c6fab1f063d06cfd9/apps/local/src/tests/pilot.test.ts). Un peer separato senza scritture riceve criteri, diff e prove. Provocare un veto anche a test verdi. Restituire il finding, correggere e ripetere l'intero gate sul nuovo SHA. Provare limite esaurito, alterazione di file o indice, scadenza e doppia decisione. Arrestare il servizio prima dell'effetto e dopo la creazione della ref, prima della ricevuta. Verificare ref, oggetti e reflog oppure sospendere. Il banco simula la decisione solo su fixture. Nella CLI decide l'operatore. Documentare avvio, ispezione, interruzione e ripresa.

### E · [#24](https://github.com/SteoXX/forgecrade/issues/24) · AFK

Con software T3 fissato già disponibile, spazio effimero isolato e peer senza inferenza, ripetere Q1 e Q2. Provare permessi per ruolo, identità, interruzione confermata, riavvio e risposta trattenuta. Separare test del codec, prova con binario e supporto osservato per metrica. Se manca il binario segnare “non verificato”. Una lacuna riprodotta conclude l'indagine con un blocco esplicito su F. Applicare [ADR-002](ADR-002.md) prima di cambiare percorso.

### F · [#25](https://github.com/SteoXX/forgecrade/issues/25) · HITL

Solo con E positiva e consenso circoscritto. Preregistrare [il confronto](BENCHMARK.md#confronto-reale) su Q1. Pubblicare nel rapporto locale tutti gli esiti redatti, limiti e decisione. L'apertura della issue non conferisce alcun permesso di inferenza.

## Uscita e sospensione

- **Motore offline, A–D.** Tre esecuzioni pulite su tre per ciascun caso, un solo effetto per decisione, checkout originale invariato inclusi indice, bozze e file non tracciati. Guasti tutti contenuti come previsto, nessuna esecuzione non autorizzata. Suite storiche verdi e review indipendente del commit. Un caso bloccato correttamente vale solo per il test negativo.
- **Integrazione, E.** Esito esplicito per ciascuna capability. La sola simulazione consente di lavorare sul contesto offline. Una lacuna o un esito ignoto blocca l'uso live del percorso.
- **Qualifica reale, F.** Per il solo profilo provato richiedere tre candidati ForgeCrade accettati su tre, tre consegne private confermate, confronto completo e nessuna violazione. In caso contrario conservare gli insuccessi e sospendere la promozione. Senza consenso F rimane aperta. Non chiudere la milestone come qualificata sulla sola base del gate offline.
