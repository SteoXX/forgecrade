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
originale e non invia turni. La verifica riguarda ricevute T3 già
persistite. Una ricevuta assente o parziale restituisce `turn_unconfirmed`.
La ricostruzione dalla CLI T3 in un overlay isolato non è disponibile in
questo percorso. Invoice non aveva una variante della diagnostica
`observe-worker` nella baseline.

`cargo test -p forgecrade-observer --locked` usa solo fixture temporanee.
Verifica la lettura del WAL, il rifiuto di un lock occupato o di una coda
WAL parziale, l'identità di un vero worktree Git e la mancata
conferma dopo aver alterato il checkout o rimosso la ricevuta.
