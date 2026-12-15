# Coda offline in Rust

Il motore Coda esegue il profilo sintetico M17-C fino alla QA del candidato. La preview e il journal SQLite v2 sono condivisi con `forgecrade-preview`. Il percorso di review e consegna della PR funzionale #31 segue la roadmap originale.

| Baseline | Componente Rust |
|---|---|
| `apps/local/src/dag.ts` | `engine` registra autorità, prenotazioni, dispatch, ricevute, QA, stop e riconciliazione. |
| `apps/local/src/dag-git.ts` | `forgecrade-git` isola il repository, autentica gli oggetti, mantiene le ref dei tentativi e verifica il diff. |
| `apps/local/src/tests/coda/dag-profile.ts` | `profile` verifica il brief e il manifest Coda, l'ambiente e la base. |
| `apps/local/src/tests/coda/oracle.ts` | `oracle` interpreta il TAP e confronta i vettori esterni. `forgecrade-runtime` esegue i soli comandi del profilo nel sandbox. |
| `apps/local/src/tests/coda/dag-fixture.ts` | `tests/fixtures` conserva i due piani e le risposte osservate. Il comando esplicito `dag-proposal` espone il peer deterministico del banco. |

Le fixture Q1 e Q2 condividono la base SHA-1 `4cdd925db90822d92c7e1d12800a21e671c6b4d6`. I sei file del repository sintetico mantengono gli stessi byte. Il motore usa gli stessi controlli per entrambi i grafi. I vettori sigillati restano al di fuori della risposta del peer.

Il binario viene compilato senza Node. La verifica del codice JavaScript della fixture richiede Git, Bubblewrap, prlimit e Node esterni su Linux x86_64. Se l'isolamento manca, il comando rifiuta l'esecuzione prima di registrare l'autorità. Il codice multipiattaforma conserva lettura, preview e generazione della fixture. La pipeline di distribuzione include il binario Coda nel pacchetto Linux. La QA Coda richiede il sandbox Linux. Le precedenti preview restano leggibili. Una vecchia conferma porta l'impronta del verificatore legacy. Per avviare l'esecuzione Rust con lo stesso run, creare una nuova revisione e confermarla.

## Percorso riproducibile

Compilare `cargo build -p forgecrade-coda -p forgecrade-preview --locked` su Linux con i prerequisiti sopra. L'esempio richiede `jq` per separare oggetti JSON canonici.

```sh
STAGE=$(mktemp -d)
mkdir "$STAGE/projects"
CODA=target/debug/forgecrade-coda
PREVIEW=target/debug/forgecrade-preview
CASE=q1
RUN=offline-$CASE
STATE=$STAGE/state
PROJECTS=$STAGE/projects

"$CODA" generate "$CASE" "$PROJECTS/Coda"
"$CODA" dag-input "$CASE" "$RUN" 1 Coda > "$STAGE/input.json"
jq -cSj .brief "$STAGE/input.json" > "$STAGE/brief.json"
jq -cSj .manifest "$STAGE/input.json" > "$STAGE/manifest.json"
"$PREVIEW" plan-preview-context "$PROJECTS" "$STAGE/brief.json" "$STAGE/manifest.json" > "$STAGE/context.json"
"$CODA" dag-proposal "$CASE" "$PROJECTS/Coda" "$STAGE/context.json" > "$STAGE/peer.json"
jq -cSj .reply "$STAGE/peer.json" > "$STAGE/reply.json"
jq -cSj .tape "$STAGE/peer.json" > "$STAGE/tape.json"
"$PREVIEW" plan-preview "$STATE" "$PROJECTS" "$STAGE/brief.json" "$STAGE/manifest.json" "$STAGE/reply.json" > "$STAGE/preview.json"
DIGEST=$(jq -r .planDigest "$STAGE/preview.json")
"$PREVIEW" plan-preview-confirm "$STATE" "$PROJECTS" "$RUN" 1 "$DIGEST"
"$CODA" plan-run "$STATE" "$PROJECTS" "$RUN" 1 "$DIGEST" "$STAGE/tape.json" > "$STAGE/run.json"
CANDIDATE=$(jq -r .candidateSha "$STAGE/run.json")
WORKSPACE=$(jq -ncSj --arg runId "$RUN" '{runId:$runId,revision:1}' | sha256sum | cut -d ' ' -f 1)
"$CODA" sealed "$CASE" "$STATE/dag-$WORKSPACE/repo" "$CANDIDATE"
```

Per osservare, fermare o riconciliare il run esistente usare `plan-run-status STATE RUN REV`, `plan-run-stop STATE RUN REV` o `plan-run-reconcile STATE RUN REV PROJECTS`. La riconciliazione di un esito incompleto resta sospesa e conserva le prove. Un'operazione Git già in corso termina entro il limite del sottoprocesso prima dell'acknowledgement dello stop. La QA richiede il binario `forgecrade-coda` accanto all'applicazione. Ogni invocazione già autorizzata usa un sottoprocesso Rust dedicato, con un limite monotono condiviso al lancio. Il sottoprocesso eredita il lock e, su Linux, si registra come subreaper. Bubblewrap mantiene una copia del descrittore con `--sync-fd 0` e la chiude prima di eseguire il codice del repository. La CLI in prova riceve il vettore da un file temporaneo montato in sola lettura tramite redirezione fissa, con argomenti separati. In caso di SIGKILL del coordinatore, il sottoprocesso continua fino a raccogliere anche i discendenti adottati del sandbox. Il lock resta occupato fino ad allora. Lo stop cooperativo attende l'invocazione già partita, con limite di due secondi per vettore oltre alla raccolta di processo, e impedisce l'avvio di quella successiva. La qualifica riguarda l'arresto del coordinatore. Un arresto simultaneo di tutti i processi supervisori o la perdita dell'host richiede prove distinte.

## Evidenze

Il confronto su due repository sintetici ha eseguito la CLI legacy alla baseline `204c451` e la suite Rust nella stessa configurazione Linux. Entrambi i candidati hanno lo stesso SHA e 34 eventi per run. Gli ID casuali, l'ordine tra eventi indipendenti, i tempi e le nuove impronte dell'oracolo sono variabili.

| Caso | SHA candidato coincidente | Ricevute QA positive | Vettori sigillati Rust |
|---|---|---:|---:|
| Q1, due autori indipendenti con join | `25738abed76f487289a72ce2dd75ebf04e2d0bf6` | 6 | 10/10 |
| Q2, grafo lineare | `8cdd907bf9a78b94f41c218897e44343f1ef3a29` | 6 | 9/9 |

`cargo test -p forgecrade-coda --locked` verifica il confronto, l'idempotenza, la validazione TAP, lo stop durante l'attesa del lock QA, SIGKILL durante un controllo reale e la riconciliazione al confine tra ricevute aggregate e conferma. La prova SIGKILL ha rilevato una finestra di rilascio anticipato nella versione precedente, prima dell'aggiunta del sottoprocesso che raccoglie i discendenti. Il test di riconciliazione ricostruisce l'ultimo checkpoint transazionale su una fixture realmente eseguita, verifica il candidato quando coincidono tutte le prove e lo lascia sospeso se cambia un digest. Su Linux con i prerequisiti, `FORGECRADE_REQUIRE_CODA_SANDBOX=1 cargo test -p forgecrade-coda --locked` richiede che vengano eseguite anche le prove positive del sandbox. Il confronto non costituisce una qualifica di provider reali, consegna remota o runtime multipiattaforma.
