# Runtime dei controlli locali

`run_check` sostituisce la coppia `packages/runtime/src/node-check.ts` e
`check-stage.ts` per i profili Test e Build. L'applicazione autorizza lo SHA e
registra l'intento prima della chiamata. Il crate riceve due blob dalla
revisione autorizzata, crea una directory privata e avvia solo l'argomento
previsto dal profilo. La persistenza delle ricevute è responsabilità del
chiamante. Le directory temporanee lasciate da un arresto forzato non vengono
scoperte, riutilizzate o cancellate ricorsivamente durante la ripresa.

La verifica di disponibilità usa un comando Linux confinato e controlla i
mount e la rete in Rust. La presenza di Node è verificata come prerequisito
facoltativo per i progetti JavaScript. L'applicazione può aprirsi anche senza
questo strumento. Durante un controllo, il runner verifica l'eseguibile
all'interno della sandbox prima di aprire il sorgente. Gli altri sistemi
restituiscono `Unavailable` senza avviare un processo.

Bubblewrap mantiene il namespace PID, il segnale di morte del genitore e il
limite di durata. Sono mantenuti `prlimit`, l'ambiente vuoto, il mount dei
sorgenti in sola lettura e il filesystem temporaneo da 16 MiB per le build. La
root effimera è ora in sola lettura. I report non includono i flussi del
progetto. L'ambiente deve fornire Bubblewrap con namespace utente, supporto
`--disable-userns` e `--json-status-fd`, `prlimit` e Node di sistema.

`diagnose_text`, `repair_suite` e `review_text` coprono il percorso QA di
`apps/local/src/work-provider.ts` e `test-finding.ts`. Un nuovo processo
riesegue solo gli ingressi contestati, con duplicati e ordine originali.
L'oracolo applica le trasformazioni in Rust e le aspettative vengono passate
come dati di test alla toolchain del progetto. La verifica indipendente di
Minutes copre tutti i 6.000 risultati attesi e calcola i valori in Rust.

## Verifiche

- `cargo test -p forgecrade-runtime --locked` esegue i controlli portabili.
- `cargo test -p forgecrade-runtime --locked -- --ignored` verifica il runner
  reale, la cancellazione con un processo figlio, il parsing dei test generati,
  il riesame sul modulo originale e il limite superiore dell'oracolo Minutes.
- Confronto locale su Linux con Bubblewrap 0.11.1 e Node 22.22.1, cinque
  fixture eseguite su entrambi i runner. Quattro esiti corrispondono. Il nuovo
  runner respinge la scrittura in una directory della root effimera mentre il
  runner legacy la consentiva all'interno del namespace. Questo esercizio non
  scrive sul filesystem host e non riguarda le build su `/output`.

Il runner condiviso per Coda riceve solo i blob ammessi dal profilo e distingue
comandi unitari, suite CLI e un singolo vettore su stdin. I valori passati dopo
l'entry point non possono diventare opzioni Node. Stdout e stderr restano
separati e limitati per consentire il confronto nell'oracolo. Il test Linux
`coda_cli_keeps_argv_input_and_stderr_separate` verifica il confine con un
processo effettivo.

## Catalogo M14

`catalog_files` riproduce i 1.027 blob sotto `library`. Il test confronta
l'impronta SHA-256 dei nomi e dei contenuti con quella ricavata dal generatore
legacy. L'identificativo dell'oracolo originale resta
`8a0d5825c6ae15cd668dbe377e9415d0bc12ac8657da931dbc054b2850882b49`.
Git e il coordinatore verificano l'albero, i blob candidati e la discendenza
prima di chiedere il collaudo.

`score_catalog` crea una copia privata con il catalogo esatto e avvia i
comandi fissi. Esercita le 1.024 pagine in `/output`, i 12 controlli
indipendenti e la stessa suite candidata sul candidato e sulla base.
Il test Linux `catalog_builds_1024_pages_and_checks_the_exact_legacy_oracle`
copre sia il caso corretto con 12/12 riscontri, sia il risultato incompleto con
una normalizzazione deliberatamente errata.
