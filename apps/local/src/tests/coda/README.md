# Coda per M17

Banco sintetico offline per la [issue #20](https://github.com/SteoXX/forgecrade/issues/20). Entrambi i casi partono dal commit `4cdd925db90822d92c7e1d12800a21e671c6b4d6`. La generazione richiede una destinazione nuova e fissa formato Git SHA-1, identità, date, template e branch. Il repository ha sei file, nessun remoto e nessuna dipendenza npm.

## Riproduzione

Da una copia di ForgeCrade su Linux x64, con Node 22.22.1, pnpm 11.25.0, Git, Bubblewrap, prlimit e cache pnpm disponibile.

```sh
pnpm install --offline --frozen-lockfile
pnpm compile:node
node --test apps/local/dist/tests/coda.test.js
```

Dove è in uso il lock di orchestrazione M17, eseguire installazione e compilazione sotto quel lock. I test Coda sono rilevati anche da `pnpm test:local`. Per ispezionare i contratti o creare due copie pulite nella stessa esecuzione:

```sh
stage=$(mktemp -d)
node apps/local/dist/tests/coda/cli.js manifest q1
node apps/local/dist/tests/coda/cli.js manifest q2
node apps/local/dist/tests/coda/cli.js generate q1 "$stage/q1"
node apps/local/dist/tests/coda/cli.js generate q2 "$stage/q2"
sha=4cdd925db90822d92c7e1d12800a21e671c6b4d6
node apps/local/dist/tests/coda/cli.js check q1 "$stage/q1" "$sha" unit
node apps/local/dist/tests/coda/cli.js check q1 "$stage/q1" "$sha" cli
node apps/local/dist/tests/coda/cli.js check q1 "$stage/q1" "$sha" legacy
node apps/local/dist/tests/coda/cli.js check q1 "$stage/q1" "$sha" sealed
```

L'ultimo comando termina con exit 1 sulla base. Per Q2 usare il suo repository e lo stesso SHA. Il comando `check` accetta solo SHA completi e i quattro ID di controllo documentati. Produce una ricevuta con i conteggi disponibili. Gli exit della CLI di verifica sono 0 per passaggio, 1 per asserzioni fallite, 124 per timeout e 2 per errore. Per `legacy` e `sealed` l'exit nella ricevuta è il risultato complessivo del controllo esterno. Gli exit dei singoli processi, compreso 2 per l'uso invalido di Coda, concorrono alle asserzioni e non sono pubblicati individualmente. Per i controlli visibili la ricevuta riporta l'exit di Node. Durata in millisecondi monotoni dall'inizio della verifica, comprensiva dello staging.

## Confine dell'oracolo

Fornire all'autore esclusivamente il brief del caso e il repository generato. In quella copia i controlli visibili sono `node --test test/select.test.mjs test/summary.test.mjs` e `node --test test/cli.test.mjs`. Riservare questo harness, i controlli positivi e negativi e i risultati sigillati al verificatore. Eseguire il giudizio finale sullo SHA congelato. L'oracolo legge gli oggetti Git in un sandbox senza rete che monta in sola lettura solo l'archivio della fixture. La configurazione, i riferimenti e la copia di lavoro del repository non entrano nel sandbox Git. I metadati indiretti di Git e i link sono rifiutati prima della lettura. La lettura ricalcola SHA-1 sugli oggetti Git del grafo a partire dal candidato. Verifica l'ascendenza dalla base prima di ricostruire lo snapshot con i tree, i sottoalberi e i blob autenticati. Il limite complessivo della lettura è di 5 secondi, con al massimo 4.096 voci nei metadati, 32 commit, 320 oggetti e 2 MiB per il batch. Si applicano gli stessi limiti di CPU, memoria e processi previsti per il sandbox Node. Il profilo accetta una radice creata dal generatore con configurazione Git dedicata e archivio locale, senza sottodirectory Git o cloni con oggetti condivisi. Congelare lo SHA e lasciare la struttura dell'archivio stabile durante la verifica. Usa processi con namespace separati, ambiente ripulito e limiti di tempo, risorse e output. I vettori sigillati rimangono nel processo verificatore. Ogni invocazione della CLI riceve solo i dati della prova corrente su stdin e gli argomenti fissati. La suite non scrive sul repository candidato.

`manifest` stampa il brief con ID dei criteri, il record CaseV1, l'ambiente e il manifest fidato con impronte di fixture e suite. CaseV1 rimane identico mentre si verificano candidati diversi. In una ricevuta visibile il digest lega l'oracolo, il comando selezionato e le impronte dei soli file di test effettivamente copiati dallo SHA candidato per quel comando. Ogni sandbox visibile contiene i sorgenti e soltanto i test indicati dal proprio comando. Gli import da un'altra suite falliscono anche attraverso i sorgenti. Legacy e sigillata ricevono solo i sorgenti. Lo SHA del candidato identifica i sorgenti. Le suite esterne legano i vettori e il codice dell'oracolo, senza stamparne il contenuto. Le risposte JSON della CLI sono canoniche e senza newline finale.

Le ricevute pubblicano solo dati redatti. Per ogni criterio esterno `total` è il numero di vettori pianificati, `completed` conta quelli con esito osservato e `passed` conta i successi tra questi. Se `completed` è zero, `passed` è null. Dopo un timeout il conteggio complessivo conserva il subtotale osservato. `check` accetta un AbortSignal dalla chiamata TypeScript. Un annullamento precedente all'avvio produce `skipped`. Il sandbox parte in un gruppo di processi dedicato. Annullo e scadenza arrestano il gruppo anche se il launcher è già uscito. Un annullamento durante la lettura Git o l'esecuzione produce `error` con motivo `aborted`. Un timeout durante la lettura ha motivo `snapshot_timeout`. Una scrittura fallita nello staging produce `error` con motivo `staging_io`. Dopo l'esecuzione o un errore, il verificatore tenta la rimozione dello staging. Se la rimozione fallisce, restituisce `error` con motivo `cleanup_io` e conserva exit code, conteggi e criteri osservati. Per una verifica usare la radice reale del repository generato. La generazione richiede un padre reale e una destinazione nuova.

| Controllo                     | Unit / CLI visibili | Legacy | Sigillata                      |
| ----------------------------- | ------------------- | ------ | ------------------------------ |
| Base Q1                       | 2/2 · 2/2           | 2/2    | 0/10                           |
| Q1 positivo                   | 4/4 · 3/3           | 2/2    | 10/10                          |
| Q1 con ordinamento alfabetico | CLI 3/3             |        | 9/10                           |
| Base Q2                       | 2/2 · 2/2           | 2/2    | 0/9                            |
| Q2 positivo                   | 4/4 · 3/3           | 2/2    | 9/9                            |
| Q2 con processo in attesa     |                     |        | timeout, 9 vettori pianificati |

Il test verifica anche che la copia effimera rispetti l'ordine originale, escluda indice e bozze locali e respinga file aggiunti. Il rapporto di controllo misura file, righe e byte della patch sullo SHA e pubblica conteggi per criterio. L'aggregazione include tutte le prove avviate. Il caso con 40 s di fallimento e 60 s di successo misura 100 s per accettato. Con zero accettati conserva il totale e lascia il rapporto null. Per i consumi incompleti pubblica il subtotale e la copertura con motivo, in modo da lasciare esplicita la parte ignota.
