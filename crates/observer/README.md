# Osservazione dei worker sospesi

Su Linux, chiudi ForgeCrade e qualsiasi altro scrittore dello stato. Fornisci
la directory privata originale, la radice registrata dei progetti e gli ID
della richiesta e del tentativo. Usa percorsi assoluti canonici.

```sh
cargo run --locked -p forgecrade-observer -- \
  "$STATE" "$PROJECTS" "$PROJECT_ID" "$RUN_ID" "$ATTEMPT_ID"
```

La CLI legge un tentativo autore T3 del profilo sintetico Testo, sospeso
senza gate o esito registrato. Apre SQLite solo su una copia privata del
database e del WAL. Rifiuta contesa, journal pendenti, WAL troncato o drift
dei file originali. Verifica l'intento, la ricevuta conservata, l'intervallo
del turno, il worktree e la ref privata del tentativo. Controlla il parent
del commit, l'attribuzione, l'ambito del diff e i byte dei due file. Il
report JSON espone solo stato, motivo e, quando confermati, ID del
tentativo e SHA. Il codice di uscita è 0 per l'evidenza confermata, 2 per
un caso inconcludente e 1 per argomenti non validi.

La CLI conserva lo stato sospeso. Non pubblica ref, non scrive il database
originale e non invia turni. La lettura locale verifica le ricevute T3 già persistite. Per ricostruire
una ricevuta mancante o confrontare una ricevuta con la cronologia T3,
imposta `FORGECRADE_T3_BINARY` sul percorso canonico del binario T3 0.1.16
qualificato ed esegui lo stesso comando. Occorrono Bubblewrap con namespace
utente e overlay temporaneo e `prlimit`. Su sistemi senza queste garanzie
l'esito rimane inconcludente.

L'overlay usa copie private e limitate dello stato T3, dei metadati Git e
delle prove. Rifiuta symlink, hardlink, socket, file speciali e variazioni
delle copie sorgente. Avvia il servizio T3 senza bootstrap in un namespace
con il solo loopback. Il processo espone soltanto le letture pubbliche
`thread list` e `thread show` al verificatore. Le scritture di servizio
rimangono nell'overlay. Non vengono montati broker, controllo, home utente
o strumenti di inferenza. Il risultato ricostruito resta in memoria.

Una ricevuta parziale o discordante restituisce `turn_unconfirmed`.
Un turno pendente restituisce `turn_pending`. Invoice non aveva una
variante della diagnostica `observe-worker` nella baseline.

`cargo test -p forgecrade-observer --locked` usa solo fixture temporanee.
Verifica la lettura del WAL, il rifiuto di un lock occupato o di una coda
WAL parziale, l'identità di un vero worktree Git e la mancata
conferma dopo aver alterato il checkout o rimosso la ricevuta.


Su Linux con Bubblewrap e supporto overlay, esegui la prova con il peer T3
sintetico Rust. La prova verifica ricostruzione senza scritture, turno
pendente, rifiuto di un socket nello stato e conflitto con una ricevuta.

```sh
cargo test --locked -p forgecrade-observer --test observed \
  recovers_missing_receipt_through_native_read_only_overlay -- --ignored
```

Per verificare la ricostruzione con il binario T3 0.1.16, indica la directory
canonizzata del bundle verificato. Il test prepara un journal sintetico con
un peer Rust locale e verifica la lettura del journal con T3 in un overlay
separato. Entrambe le fasi usano un namespace di rete isolato, senza
credenziali o provider reali.

```sh
FORGECRADE_OBSERVER_TEST_T3_BUNDLE=/percorso/al/bundle/t3-0.1.16-linux-x64 \
  cargo test --locked -p forgecrade-observer --test observed \
  recovers_native_t3_0_1_16_synthetic_author_without_writing_receipt -- --ignored
```

La CLI richiede il percorso canonico del binario `t3`. Come la diagnostica desktop, verifica gli SHA-256 del runtime e degli asset su una copia privata prima del primo avvio. Solo i file previsti entrano nella copia. Servono spazio temporaneo per le copie e supporto alla riserva di 16 GiB di spazio virtuale per gli isolate V8. Il limite old space è 384 MiB. Il test di trasporto inietta il peer sintetico direttamente in Rust e verifica anche che la procedura riservata al bundle qualificato lo rifiuti.
