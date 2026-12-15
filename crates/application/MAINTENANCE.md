# Manutenzione locale di ForgeCrade

`forgecrade-maintenance` usa le stesse API Rust del desktop. I comandi emettono JSON con identificativi sintetici, revisioni, ricevute o conteggi. L'output non include percorsi locali, contenuto Git, testo delle richieste o identificativi del provider.

Compilazione con la toolchain fissata nel workspace.

```sh
cargo build -p forgecrade-application --bin forgecrade-maintenance --locked
```

Per impostazione predefinita la CLI apre la directory dati nativa di ForgeCrade. Passa `--state-dir DIRECTORY` **prima** del comando per selezionare una directory diversa. Il processo deve poter acquisire il lock della sessione desktop. Per le prove usa una directory temporanea priva di dati personali.

## Fixture Atlas

```sh
forgecrade-maintenance inspect
forgecrade-maintenance decision < decision.json
forgecrade-maintenance plan-audit
```

`inspect` legge soltanto lo storico Atlas registrato, senza preparare la fixture o invocare il peer. Verifica lo storico Atlas su una copia temporanea del journal principale. Se il journal manca, restituisce un elenco vuoto. Il report include lo SHA di base, lo stato della run, la versione e le eventuali approvazioni.

`decision` accetta il formato JSON legacy e consuma una sola decisione sul gate esatto. Usa `projectId` uguale ad `atlas-demo` e copia `runId`, `baseSha` e `approvalId` dallo stato verificato. Inserisci `actor` uguale a `local-reviewer`, `action` uguale a `record-result` e la scelta esplicita `approve` o `reject`. Scegli una `key` tra 3 e 64 caratteri ASCII minuscoli, cifre o trattini, con lettera o cifra iniziale. Ripeti la stessa chiave e lo stesso payload per rileggere una decisione dall'esito incerto. Un gate scaduto, una revisione diversa o un riuso della chiave con altri dati causano un rifiuto. La decisione riguarda la sola registrazione locale del risultato sintetico.

`plan-audit` verifica il journal Invoice su una copia temporanea e mostra sequenza, data e tipo degli eventi. La consultazione lascia intatti il database attivo e le ricevute pendenti. Nessuno di questi comandi avvia una run.

## Copie verificate

```sh
forgecrade-maintenance backup-check
forgecrade-maintenance snapshot local
forgecrade-maintenance restore local DIGEST
```

- `backup-check` crea una copia temporanea SQLite del journal principale, ricostruisce lo storico separatamente e restituisce versione, dimensione, digest e conteggi verificati.
- `snapshot local` conserva un archivio immutabile nella directory dati selezionata. Il digest restituito identifica il manifest verificato dal motore di archiviazione.
- `restore local` verifica il digest fornito e ricostruisce lo storico in una nuova directory privata della stessa area dati. Il restore non apre il database attivo e non riprende sessioni o approvazioni.

Il codice di uscita 0 indica un risultato, 2 un rifiuto e 75 un archivio non disponibile o un lock occupato. Un rifiuto contiene un codice stabile nel campo `reason`.

## Test

```sh
cargo test -p forgecrade-application --test maintenance --locked
```

Le prove verificano assenza di invii in consultazione, rifiuto di un gate fuori ambito, idempotenza della decisione, conservazione delle ricevute pendenti e ricostruzione dello storico con il database attivo inaccessibile.
