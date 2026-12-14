# Preview locale M17

Usa un repository Git SHA-1 sintetico senza remoti e una directory privata per brief, manifest, risposta del peer e journal. La root dei progetti contiene il repository in una sottodirectory con `.git` locale. Lo stato della preview va fuori dalla root dei progetti. Per compilare la CLI segui i [prerequisiti locali](../README.md) ed esegui `pnpm compile:node`.

## Dati di ingresso

| File                 | Campi                                                                                                                                                                                                                                                                               |
| -------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Brief v1             | `version` vale 1. `runId`, `revision`, `caseId`, `project`, `branch` e `baseSha` identificano la richiesta. `project` è il nome della sottodirectory. `objective` descrive la richiesta, `constraints` contiene i vincoli e `criteria` contiene le coppie `{id,text}`.              |
| Manifest fidato v1   | `version` vale 1, `profile` vale `m17-preview-v1` e `caseId` corrisponde al brief. Include `environmentDigest`, `suites: {visibleDigest,sealedDigest}`, `files: [{path,writable}]`, `checks: [{id,argv,timeoutMs}]` e `limits`. `argv` descrive il controllo deciso dall'operatore. |
| Risposta del peer v1 | `version` vale 1 e `contextDigest` corrisponde al pacchetto emesso. `kind: "proposal"` include `plan` in formato PlanV1, `kind: "question"` include una sola `question`, `kind: "refusal"` include `reason: "outside_scope"`.                                                       |

Usa SHA Git completi a 40 cifre e digest SHA-256 esadecimali minuscoli. `briefDigest` e `suiteDigest` identificano rispettivamente i byte del brief e del manifest che contiene le impronte delle due suite. `policyDigest` identifica la coppia `{manifest,provenance}` in JSON canonico.

`contextDigest` copre il pacchetto canonico con ruolo, richiesta, criteri, SHA e digest dei file selezionati nel commit, accessi, ID e timeout dei controlli, budget e provenienza. La provenienza contiene le etichette versionate del peer a file, dello schema del contesto, del lettore JSON locale e del profilo documentale. Prompt di inferenza, modello, reasoning e skill hanno valore `n/a`. La CLI legge la risposta JSON da file e verifica il digest del contesto riportato nella risposta. La guida, le skill e le eventuali configurazioni esterne restano fuori dal pacchetto. Comandi, contenuto delle suite e byte dei sorgenti restano locali.

Un PlanV1 riprende `version`, `runId`, `revision`, `case` e `policyDigest` del contesto, più `limits` e `nodes`. Ogni nodo ha `id`, `needs`, `reads`, `writes`, `criteria` e `checkIds`. `limits` può restringere i tetti del contesto. Il profilo ammette fino a 3 nodi, 2 autori, 9 tentativi, 2 correzioni, 180.000 ms di pianificazione e 720.000 ms di esecuzione. Il piano riserva almeno un tentativo per nodo, uno per il planner e uno per la review. La somma dei timeout dei controlli elencati dai nodi deve rientrare nel budget di esecuzione. Un accesso concorrente allo stesso file deve essere ordinato mediante dipendenze se almeno uno dei nodi scrive il file.

Gli oggetti v1 generati usano JSON compatto, chiavi ASCII in ordine lessicografico ricorsivo, ordine dichiarato degli array, interi sicuri e nessun newline finale nel calcolo del digest. I contratti applicativi sono in [preview.ts](../packages/contracts/src/preview.ts).

## Comandi

`PROJECTS` è la root autorizzata dei repository sintetici. Il padre di `STATE` deve esistere. Al posto di `RUN`, `REV` e `DIGEST` usa l'ID del run, la revisione e il `planDigest` mostrato nella proposta.

```sh
node apps/local/dist/cli.js plan-preview-context "$PROJECTS" brief.json manifest.json
node apps/local/dist/cli.js plan-preview "$STATE" "$PROJECTS" brief.json manifest.json reply.json
node apps/local/dist/cli.js plan-preview-read "$STATE" "$RUN" "$REV"
node apps/local/dist/cli.js plan-preview-status "$STATE" "$RUN" "$REV"
node apps/local/dist/cli.js plan-preview-events "$STATE" "$RUN" "$AFTER"
node apps/local/dist/cli.js plan-preview-confirm "$STATE" "$PROJECTS" "$RUN" "$REV" "$DIGEST"
```

- `plan-preview-context` stampa il contesto con il suo digest. Gli input con file assenti, non regolari o fuori ambito vengono rifiutati.
- `plan-preview` valida e registra la risposta. La proposta mostra ordine, aree di lettura e scrittura, criteri, controlli, budget e digest. Una domanda conserva lo stato `needs_input`. In entrambi i casi la ricevuta riporta run, revisione, digest del contesto, fase e sequenza progressiva del run.
- `plan-preview-read` rilegge l'esito registrato da un nuovo processo con il solo journal. Le revisioni partono da 1 e crescono di uno. Per modificare brief o proposta usa una nuova revisione dello stesso caso. Un arresto dopo la registrazione dell'intento lascia la revisione in `planning_pending`. L'intento resta consultabile e la stessa richiesta non richiama il peer.
- `plan-preview-status` mostra la prova di conferma registrata, con l’orario UTC in millisecondi dall’epoca e la relativa ricevuta. La conferma storica resta disponibile dopo il drift della base o l’apertura di una revisione successiva. Se la revisione è ancora priva di conferma, il comando mostra lo stesso esito di `plan-preview-read`.
- `plan-preview-events` rilegge fino a 100 ricevute in ordine di sequenza attraverso le revisioni. Usa `AFTER=0` per iniziare e passa la sequenza dell’ultima ricevuta come cursore della pagina seguente. Le fasi sono `intent`, `outcome` e `confirmation`.
- `plan-preview-confirm` ricontrolla identità del repository, branch, SHA, ultima revisione e digest. Registra soltanto la presa visione della preview. La conferma è idempotente e restituisce `preview_confirmed`. L'esecuzione richiederà un'autorizzazione distinta sul candidato.
- I rifiuti restituiscono JSON `kind: "refusal"`, un codice stabile e, se presente, il riferimento alla ricevuta. Una lacuna nella sequenza del run dà `incompatible_replay` con exit 2 e blocca letture e scritture, anche se il cursore indica un punto successivo alla lacuna. Una base avanzata blocca la conferma mentre la preview registrata resta leggibile.
- Se SQLite resta occupato oltre i tre secondi di attesa, la CLI restituisce `journal_busy` con exit 75. Un nuovo tentativo è esplicito. Se esiste già un intento, rileggi la revisione per vedere l’ultimo esito registrato.

Il journal `preview.sqlite` contiene criteri, manifest e percorsi sintetici. Conservalo nella directory privata. Il formato SQLite 2 richiede un nuovo journal per le prove avviate con il prototipo che numerava gli eventi per revisione. Il formato sperimentale precedente viene rifiutato con `incompatible_replay` e può restare archiviato nella sua directory. Il test locale crea i propri repository temporanei ed esercita le due topologie, rifiuti, interruzione, replay e conferma.

```sh
node --test apps/local/dist/tests/preview.test.js
```
