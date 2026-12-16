# Pilot offline e prove sintetiche

Il comando Rust `forgecrade-pilot` usa il registro SQLite e il motore Testo condivisi con il desktop. La modalità Pilot registra solamente il repository sintetico generato con branch `pilot-base` e SHA `c9b654a8df01c7da6187ff3d49b3f9a807c4833f`. I ruoli sono deterministici. Il profilo ammette al massimo otto richieste, un'attività autorizzata alla volta e il controllo del target. La build del target e i provider esterni sono esclusi. L'esecuzione richiede Linux, Git e la sandbox Bubblewrap con Node per i soli test del repository sintetico.

```sh
cargo build -p forgecrade-pilot --release --locked
root="$(mktemp -d)"
target/release/forgecrade-pilot init "$root/pilot"
target/release/forgecrade-pilot run "$root/pilot"
target/release/forgecrade-pilot audit "$root/pilot"
```

Nel desktop Linux seleziona **Fixture → Pilot → Crea fixture Pilot** e scegli la cartella padre. Il programma crea `ForgeCrade-Pilot` solo se assente. Per riaprire lo stato scegli **Apri cartella Pilot** sulla directory della fixture. La registrazione resta esplicita. Il profilo fissa il checkout e il ramo. Inserisci una richiesta, esamina piano, risultati e diff, poi decidi sullo SHA esatto. La chiusura del Pilot lascia intatto lo stato.

`init` rifiuta una directory già esistente. `run` conduce una richiesta sintetica fissa fino alla decisione o rilegge quella già presente. La procedura registra una proposta del peer e conferma esclusivamente il digest e la trasformazione sintetica attesi. L'audit emette le sequenze, i ruoli, gli SHA, lo stato e le durate disponibili da una copia SQLite isolata. I testi originali, il diff, i percorsi e i token di autorizzazione rimangono nel rispettivo ambito.

Una decisione richiede lo SHA intero pubblicato nell'audit. Riesaminare il candidato prima di scegliere `approve` o `reject`.

```sh
target/release/forgecrade-pilot decide "$root/pilot" "$candidate" approve
target/release/forgecrade-pilot snapshot "$root/pilot"
target/release/forgecrade-pilot restore "$root/pilot" "$manifest_digest"
```

Il controllo autonomo di rilascio usa solo la base sintetica fissata. Una
ripetizione dello stesso incarico rilegge l'esito già registrato. Dopo la
decisione sul piano è possibile eseguirlo con questi comandi.

```sh
target/release/forgecrade-pilot check "$root/pilot"
target/release/forgecrade-pilot drain "$root/pilot"
```

Durante un controllo in corso, SIGINT e SIGTERM lasciano terminare la scrittura
dell'esito prima di rilasciare il lock. `drain` attende fino a 30 secondi e
restituisce l'audit redatto. A proprietario assente riconcilia la ricevuta
della prenotazione o registra l'interruzione secondo il journal. Il comando
non autorizza nuovi controlli. Durante l'attesa, `audit` resta disponibile
in sola lettura.

Il ripristino autentica il manifest, ricostruisce un archivio storico privato e lascia inalterato lo stato attivo. Gli archivi e il database sono riservati all'operatore. I percorsi moderni separano `state` da `projects`. La lettura di un registro legacy con identità valida resta possibile via `audit`; l'avvio operativo sul layout precedente richiede una migrazione separata.

`benchmark` misura tre esecuzioni per Atlas, Invoice e Invoice limitato in directory temporanee nuove. `scale` misura separatamente la creazione e la verifica Git in batch del baseline storico del catalogo, con 1.029 file, 32.768 righe e 1.032 oggetti raggiungibili. I tempi riguardano il controllo dell'inventario iniziale. La qualifica del DAG e il confronto M14 usano il comando dedicato descritto sotto.

```sh
cargo test -p forgecrade-pilot --locked
cargo test -p forgecrade-pilot --locked -- --ignored
```

La seconda suite richiede un host Linux in grado di avviare i test confinati. Verifica la conservazione del gate attraverso la riapertura, il rifiuto di uno SHA diverso, la creazione singola della ref approvata, la conservazione dell'indice e delle modifiche locali, e la ricostruzione dell'archivio. I casi ignorati dalla suite generale vanno riportati come tali finché non sono stati eseguiti su un host qualificato.

## Confronto sintetico M14

```sh
cargo run -p forgecrade-pilot --release --locked -- scale --offline
cargo test -p forgecrade-pilot --locked --test catalog_cli -- --ignored
```

Entrambi i bracci creano una copia privata temporanea della stessa base
Catalog, con una bozza nel checkout e una nota fuori indice. Il comando
richiede un host Linux con sandbox qualificata. Il braccio `forge-peer` ammette due tentativi concorrenti e richiede QA e
review. Nel braccio `peer-single` un solo autore
sintetico modifica gli stessi due file. Ogni candidato viene verificato con
l'oracolo M14 da 1.024 pagine e 12 controlli, più il test di regressione sul
candidato e sulla base. Le directory effimere vengono ripulite.

Le due righe JSON riportano base, candidato, digest della suite e qualità.
Il braccio Forge misura la preparazione del candidato fino al gate, la
decisione e la riapertura del coordinatore dopo aver scartato l'esito al
confine del client. Osserva la consegna già registrata e verifica una sola ref
attribuita. Il braccio singolo misura il tempo dall'avvio dell'autore fino
all'oracolo e conserva il candidato solo nella propria ref di tentativo.

`reservationOverlapMs` misura gli intervalli fra prenotazioni durevoli e
relativi esiti. Le scritture Git sono serializzate per integrità. `gateMs`
comprende anche la qualifica integrata nel gate del profilo Rust. I tempi
descrivono questi percorsi su uno specifico host. Il comando non avvia servizi
web, provider reali o inferenze e il confronto non misura il loro costo.
