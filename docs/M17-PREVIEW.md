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

## Esecuzione offline fino alla QA

Usa Linux x64, Bubblewrap, prlimit e Node 22.22.1. La CLI verifica che il binario Node effettivo parta nel sandbox anche se si trova fuori da `/usr/bin`. Se mancano le capability, `plan-run` rifiuta l'esecuzione con `execution_unavailable`. Si può ancora produrre e leggere la preview.

Questo esempio usa il peer deterministico del banco Coda. I file emessi contengono solo dati sintetici e restano nella directory temporanea. Usa `CASE=q2` per il grafo lineare, con una nuova directory dallo stesso commit base.

```sh
STAGE=$(mktemp -d)
mkdir "$STAGE/projects"
CLI=apps/local/dist/cli.js
CODA=apps/local/dist/tests/coda/cli.js
CASE=q1
RUN=offline-$CASE
PROJECT=Coda
STATE=$STAGE/state
PROJECTS=$STAGE/projects

node "$CODA" generate "$CASE" "$PROJECTS/$PROJECT" > "$STAGE/case.json"
node "$CODA" dag-input "$CASE" "$RUN" 1 "$PROJECT" > "$STAGE/input.json"
split_json() {
  node --input-type=module - "$STAGE" "$1" <<'JS'
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { canonical } from './apps/local/dist/tests/coda/fixture.js'
const [root, file] = process.argv.slice(2)
for (const [key, body] of Object.entries(JSON.parse(readFileSync(join(root, file), 'utf8'))))
  writeFileSync(join(root, key + '.json'), canonical(body), { mode: 0o600 })
JS
}
split_json input.json
node "$CLI" plan-preview-context "$PROJECTS" "$STAGE/brief.json" "$STAGE/manifest.json" > "$STAGE/context.json"
node "$CODA" dag-proposal "$CASE" "$PROJECTS/$PROJECT" "$STAGE/context.json" > "$STAGE/peer.json"
split_json peer.json
node "$CLI" plan-preview "$STATE" "$PROJECTS" "$STAGE/brief.json" "$STAGE/manifest.json" "$STAGE/reply.json" > "$STAGE/preview.json"
DIGEST=$(node --input-type=module -e 'import { readFileSync } from "node:fs"; console.log(JSON.parse(readFileSync(process.argv[1])).planDigest)' "$STAGE/preview.json")
node "$CLI" plan-preview-confirm "$STATE" "$PROJECTS" "$RUN" 1 "$DIGEST"
node "$CLI" plan-run "$STATE" "$PROJECTS" "$RUN" 1 "$DIGEST" "$STAGE/tape.json"
```

Verifica la preview e il file del peer prima di invocare `plan-run`. L'invocazione autorizza una singola esecuzione sul digest passato e fissa anche l'impronta della risposta del peer. Una richiesta identica rilegge l'esecuzione esistente. Dopo 15 minuti dalla presa visione l'autorizzazione scade, con un tetto di 12 minuti per l'esecuzione. Il journal consuma il budget per run alla prenotazione, prima di ogni invio al planner o a un autore. Il limite attraversa revisioni e riavvii, comprende gli intenti privi di ricevuta e riserva un tentativo per la review quando l'esecuzione è autorizzata. L'esecuzione C usa al massimo tre autori complessivi, due contemporanei e zero correzioni automatiche.

La proiezione Coda del brief e del manifest applicativi viene ricostruita dai dati del banco. `source` lega il brief e la suite originali di Coda. Il record applicativo conserva i digest dei byte canonici delle proiezioni, la stessa identità di caso, base e ambiente. Le ricevute CheckV1 mantengono il digest dello specifico controllo sul candidato. Per le suite visibili comprende i test effettivamente letti da quello SHA. Le firme di Q1 sono nel brief fissato prima della proposta. Il peer a file fornisce sostituzioni di file già autorizzati con assert sui digest di letture e preimmagini. Gli SHA dei genitori rimangono nel contesto e nella traccia di ogni tentativo.

La QA aggregata esegue sempre `unit`, `cli` e `legacy` sul candidato. Gli ambienti di esecuzione sono worktree di un repository privato sotto `$STATE/dag-…`. Le ref di tentativo conservano i commit per l'ispezione. L'originale viene consultato per verificarne identità e ref. La traccia riporta sequenze, intervalli, genitori, diff per percorso e ricevute redatte. Il banco esegue inoltre `sealed` come prova indipendente sullo SHA QA, fuori dal pacchetto degli autori. L'esito del comando è `qa_passed` con SHA.

### Arresto e ripresa dell'osservazione

Da un secondo terminale, con le stesse variabili e la stessa directory di lavoro:

```sh
node "$CLI" plan-run-status "$STATE" "$RUN" 1
node "$CLI" plan-run-stop "$STATE" "$RUN" 1
node "$CLI" plan-run-status "$STATE" "$RUN" 1
node "$CLI" plan-run-reconcile "$STATE" "$RUN" 1 "$PROJECTS"
```

`plan-run-stop` registra uno stop durevole. `stopping` indica che l'owner sta ancora terminando. `stopped` indica che i processi attesi sono usciti. Git usa processi cancellabili anche durante la creazione del repository privato. Il lock QA copre le sole attività pesanti, una alla volta per host e operatore, anche con root e journal diversi. Bubblewrap conserva il lock fino all'uscita del sandbox. La ref e il piano vengono ricontrollati dopo ogni attesa del lock. La transazione finale verifica proprietario, piano, revisione, scadenza e stop.

Se l'owner manca dopo la registrazione di un esito QA positivo, `plan-run-reconcile` usa `PROJECTS` per ricontrollare la ref, gli oggetti e i digest delle ricevute già registrate. Può confermare lo SHA entro l'autorizzazione originale. Con traccia incompleta o prove discordanti registra `paused` con `unknown_result` e conserva journal, worktree e ref private per l'ispezione. L'assenza di una ricevuta lascia il tentativo incerto anche quando un commit è visibile o un altro tentativo è fallito con un esito noto. La ripresa rilegge gli effetti osservati e mantiene l'autorizzazione monouso.

`plan-run`, `status` e `reconcile` restituiscono exit 2 per esecuzioni fallite o sospese. La versione 2 del journal della preview resta leggibile. L'estensione al primo `plan-run` registra gli eventi di esecuzione con sequenza per revisione. `plan-preview-events` continua a mostrare le sole ricevute della preview.

## Review e decisione privata

Il gate D usa la stessa copia Coda, il lock QA e il journal della preview. Dopo `qa_passed` imposta `SHA` al candidato completo indicato da `plan-run-status`. Mantieni l'originale e la copia privata disponibili per i controlli. La scadenza del gate è il primo termine tra 15 minuti dalla conferma e il budget di esecuzione del piano. Il tempo resta cumulativo anche attraverso le correzioni e i riavvii.

```sh
node "$CLI" plan-review-context "$STATE" "$PROJECTS" "$RUN" 1 "$SHA" > "$STAGE/review-context.json"
CONTEXT=$(node --input-type=module -e 'import { readFileSync } from "node:fs"; console.log(JSON.parse(readFileSync(process.argv[1])).contextDigest)' "$STAGE/review-context.json")
node "$CLI" plan-review "$STATE" "$PROJECTS" "$RUN" 1 "$SHA" "$CONTEXT"
node "$CLI" plan-delivery-status "$STATE" "$PROJECTS" "$RUN" 1
```

`plan-review-context` completa le prove mancanti. Sul primo candidato esegue l'oracolo esterno `sealed` oltre alle ricevute già registrate. Su un candidato corretto esegue `unit`, `cli`, `legacy` e `sealed`. Prima dell’avvio del reviewer, `plan-review` prenota il tentativo nel journal e verifica il budget. Il peer deterministico riceve dallo standard input solo il materiale di review e i riferimenti al tentativo. Bubblewrap monta in sola lettura l’eseguibile fissato e isola repository, journal e suite. La CLI acquisisce la risposta dal processo che ha avviato. La ricevuta lega l’identità del peer e del tentativo a SHA, contesto e criteri dichiarati. Il peer può proporre fino a quattro verifiche Coda con ID sintetici. Il runner registra ciascun intento e prova sullo SHA esatto il comando fisso `cli.mjs --status open` in un sandbox in sola lettura. Il veto richiede una ricevuta che dimostri l’esclusione del lavoro atteso. Il finding contiene severità, criterio, posizione e correzione suggerita. Un esito tecnico incerto sospende la review. Ripetere SHA e digest rilegge la stessa ricevuta. Un digest discordante sospende il gate. Una risposta persa lascia il tentativo consumato e il gate sospeso senza reinvio.

Dopo `vetoed` fornisci all'autore il finding. `CORRECTION` è un file JSON con `version: 1`, `reviewAttemptId` della review e `edits`. Ogni modifica contiene `path`, digest SHA-256 `before` dei byte del file su `SHA` e `text` con il nuovo contenuto. I file sono quelli del finding. Aggiorna `SHA` al valore emesso dal comando, quindi ripeti contesto e review sul nuovo candidato. Il gate si sospende anche dopo un riavvio quando il veto esaurisce le correzioni o il budget residuo per correzione e review. Le prenotazioni di planner, autori, reviewer e correzioni concorrono allo stesso tetto di nove tentativi.

```sh
node "$CLI" plan-correct "$STATE" "$PROJECTS" "$RUN" 1 "$SHA" "$CORRECTION"
```

Dopo `awaiting_decision` l'operatore sceglie `deliver` o `reject` sullo SHA esatto. Imposta `EVIDENCE` al campo `evidenceDigest` del risultato della review. La decisione è vincolata al rischio locale della ref privata. Il rifiuto consuma il gate. La consegna crea la ref indicata in `decision.destination` nella copia isolata sotto `$STATE/dag-…/repo`. Il risultato `delivered` richiede la ref sul candidato, una sola voce di reflog correlata alla decisione e oggetti verificati. La CLI registra il consumo prima dell'operazione Git.

```sh
node "$CLI" plan-decide "$STATE" "$PROJECTS" "$RUN" 1 "$SHA" deliver "$EVIDENCE"
node "$CLI" plan-delivery-status "$STATE" "$PROJECTS" "$RUN" 1
node "$CLI" plan-delivery-reconcile "$STATE" "$PROJECTS" "$RUN" 1
```

`plan-delivery-stop "$STATE" "$RUN" 1` registra la richiesta di arresto prima della decisione. `stopping` indica che il drenaggio è in corso. `stopped` con `stopMs` indica la cessazione confermata. Se interrompi il processo durante la pubblicazione, usa `plan-delivery-reconcile` per ispezionare l’effetto prima di riprendere. Dopo un riavvio il comando riconcilia la ref e il reflog con la decisione, anche se la scadenza è trascorsa dopo l'effetto. Se il comando Git poteva essere partito e la prova è incompleta, il gate restituisce `paused` con `unknown_result`. Se si è fermato prima dell'invio, restituisce `not_dispatched` finché l'autorizzazione era valida. In entrambi i casi conserva le evidenze e non reinvia. Ripetere la stessa decisione rilegge l'esito con le relative verifiche. Una scelta diversa richiede un altro run.

Il collaudo usa `node --test apps/local/dist/tests/delivery.test.js`. Per una serie sintetica congelata su un commit pulito, esegui `node apps/local/dist/tests/coda/delivery-benchmark.js freeze` e salva l'output in un manifest privato. Passa quel file al sottocomando `run` dopo averlo reso di sola lettura. Il runner verifica revisioni e digest prima delle tre prove Q1 e delle tre Q2 e riporta separatamente candidati accettati e consegne dimostrate.

Le anteprime e gli eventi QA precedenti restano leggibili. Una vecchia ricevuta di review importata da file richiede un nuovo run, perché manca la provenienza del processo isolato. Se la campagna si interrompe, il rapporto conserva i gate, gli SHA, i digest e le ricevute redatte osservati fino a quel momento.
