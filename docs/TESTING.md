# Verifica di ForgeCrade Desktop

Esegui le prove nella root del workspace, su dati sintetici e repository temporanei. Non usare il profilo di lavoro. I prerequisiti nativi e le versioni degli strumenti sono in [Build](BUILD.md). I risultati distinti per funzione, sistema e limitazione sono nella [matrice](migration/PARITY-MATRIX.md).

## Controlli generali

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo check --workspace --all-targets --all-features --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --doc --locked
cargo nextest run --workspace --locked
cargo build --workspace --release --locked
cargo deny check
cargo machete
cargo doc --workspace --no-deps --locked
cargo llvm-cov --workspace --locked --summary-only
```

Il workspace non espone combinazioni di feature applicative alternative. Il comando con tutte le feature verifica la chiusura del grafo. L'analisi di dipendenze e licenze usa [deny.toml](../deny.toml). La copertura standard esclude i processi esterni e i casi opzionali. Rivedi le funzioni mancanti nei moduli modificati prima di interpretare una percentuale aggregata.

## Casi ripetibili

| Area | Verifica |
| --- | --- |
| Dominio | `cargo test --locked -p forgecrade-domain` confronta prefissi, rifiuti, trasformazioni, scheduling e proprietà. I risultati registrati hanno [provenienza e limiti](../crates/domain/tests/fixtures/README.md). |
| Storage | `cargo test --locked -p forgecrade-persistence -p forgecrade-archive` copre migrazione ripetuta, rigetto di frammenti corrotti, backup WAL, interruzione e ricostruzione Git. |
| Desktop e CLI | `cargo test --locked -p forgecrade-application -p forgecrade-desktop` include la riapertura dello stato, versioni obsolete, progetti distinti, ricevute e controlli di presentazione. |
| Concorrenza | `cargo test --locked -p forgecrade-invoice -p forgecrade-preview` verifica lease, idempotenza e contesa tra processi. Il processo di crash della preview viene chiamato dal test padre. |
| T3 | `cargo test --locked -p forgecrade-t3` controlla framing, correlazione, proprietà di sessione, cancellazione e perdita di ricevute su peer sintetici. |

## Prove aggiuntive Linux

Eseguile su un account di test con Git, Bubblewrap, namespace utente, `prlimit` e `/usr/bin/node` per eseguire il codice degli esempi. Per l'overlay è richiesto il supporto di Bubblewrap a `--tmp-overlay`. La prova grafica avvia un display privato con Xvfb, xauth e xdotool. Gli eseguibili del pacchetto Linux devono provenire dalla stessa compilazione.

```sh
FORGECRADE_REQUIRE_TEXT_SANDBOX=1 FORGECRADE_REQUIRE_CODA_SANDBOX=1 cargo test -p forgecrade-git -p forgecrade-text -p forgecrade-coda --locked
cargo test -p forgecrade-runtime -p forgecrade-minutes -p forgecrade-pilot -p forgecrade-observer --tests --locked -- --ignored
cargo test -p forgecrade-desktop --test native --locked -- --ignored
```

Verificare il numero di test effettivamente eseguiti. Per Coda il caso con SIGKILL termina un coordinatore creato dal test e controlla che il lock rimanga occupato finché il processo di QA è vivo. Non eseguire manualmente l'helper di crash della preview. Un prerequisito mancante va classificato come mancata qualifica dell'host.

Per i due confronti sotto, `T3_BUNDLE` indica la directory del runtime Linux 0.1.16 già verificato e `LEGACY_CLI` il file `apps/local/dist/cli.js` della copia storica compilata. Evitare ogni credenziale e provider reale. Il primo confronto usa T3 confinato senza accesso esterno. Il secondo legge e scrive lo stesso formato con entrambe le versioni della preview su dati temporanei.

```sh
FORGECRADE_TEST_T3_BUNDLE="$T3_BUNDLE" cargo test -p forgecrade-t3 --test offline_t3 --locked -- --ignored
target/release/forgecrade-t3-check --bundle "$T3_BUNDLE"
FORGECRADE_LEGACY_CLI="$LEGACY_CLI" cargo test -p forgecrade-preview --locked --test preview compares_with_legacy_cli_in_both_directions -- --ignored --exact
```

Esegui i percorsi [Pilot](../crates/pilot/PORTING.md) e [Catalog](migration/PERFORMANCE.md) separatamente dalla batteria generale. Per la parte grafica segui il [protocollo nativo](migration/DESIGN.md). Contrassegna una piattaforma come avviata soltanto dopo aver osservato la finestra e il database inizializzato sul relativo host. Le pipeline distinte verificano i payload dei pacchetti e conservano i checksum. La qualifica completa richiede prove dell'operatore e delle tecnologie assistive sulle singole WebView.
