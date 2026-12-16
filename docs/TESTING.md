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
cargo test -p forgecrade-runtime -p forgecrade-pilot --tests --locked -- --ignored
cargo test -p forgecrade-minutes --test profile --locked -- --ignored
cargo test -p forgecrade-coda --test differential --locked alternate_node_runs_both_cases_and_rejects_mismatched_pin -- --ignored --exact
cargo test -p forgecrade-observer --test observed --locked recovers_missing_receipt_through_native_read_only_overlay -- --ignored --exact
cargo build -p forgecrade-desktop --example native_probe --locked
cargo test -p forgecrade-desktop --test native --locked -- --ignored --test-threads=1 --skip pinned_ --skip stock_codex
```

Verificare il numero di test effettivamente eseguiti. Per Coda il caso con SIGKILL termina un coordinatore creato dal test e controlla che il lock rimanga occupato finché il processo di QA è vivo. Non eseguire manualmente l'helper di crash della preview. Un prerequisito mancante va classificato come mancata qualifica dell'host.

Per verificare separatamente il server Codex 0.177.1 originale su Linux x86-64, indicare con `STOCK_BIN` la directory locale già disponibile che contiene `codex` e `codex-code-mode-host`. Il controllo verifica entrambi i digest e usa Bubblewrap, una home temporanea e la rete disabilitata. Richiede versione, inizializzazione, lettura delle capacità e arresto confermato. Nessun turno viene avviato. L’assenza dei prerequisiti produce un errore senza ricorrere al sidecar sintetico.

```sh
cargo run --locked --release -p forgecrade-t3 --bin forgecrade-t3-check -- --stock-bin "$STOCK_BIN"
FORGECRADE_TEST_STOCK_CODEX="$STOCK_BIN" cargo test --locked -p forgecrade-t3 --lib bundle::stock -- --include-ignored --test-threads=1
cargo build --locked -p forgecrade-desktop --example native_probe
FORGECRADE_TEST_STOCK_CODEX="$STOCK_BIN" cargo test --locked -p forgecrade-desktop --test native stock_codex -- --ignored --test-threads=1
```

Per le prove seguenti, `T3_BUNDLE` indica la directory del runtime Linux 0.1.16 già verificato e `LEGACY_CLI` il file `apps/local/dist/cli.js` della copia storica compilata. Evitare ogni credenziale e provider reale. Le prove T3 usano il runtime confinato senza accesso esterno. Servono spazio per i binari verificati in `/var/tmp` e spazio separato per profili e socket in `/tmp`. Eseguire i comandi in sequenza. I peer di quota e frequenza sono esempi esclusi dal pacchetto. Il test nativo li abbina al programma di prova con collegamenti fisici temporanei nella directory di compilazione. La prova Preview legge e scrive lo stesso formato con entrambe le versioni della CLI su dati temporanei.

```sh
cargo build --locked -p forgecrade-t3 --bins --examples
# Il test applicativo richiede il sidecar accanto al binario di test.
install -m 755 target/debug/forgecrade-t3-sidecar target/debug/deps/forgecrade-t3-sidecar
install -m755 target/debug/forgecrade-t3-sidecar target/debug/examples/forgecrade-t3-sidecar
bash packaging/linux/test-minutes-t3.sh "$T3_BUNDLE"
FORGECRADE_TEST_T3_BUNDLE="$T3_BUNDLE" cargo test -p forgecrade-desktop --test native --locked pinned_ -- --ignored --test-threads=1
FORGECRADE_TEST_T3_BUNDLE="$T3_BUNDLE" cargo test -p forgecrade-invoice --locked --lib -- --ignored --test-threads=1
FORGECRADE_TEST_T3_BUNDLE="$T3_BUNDLE" cargo test -p forgecrade-application --test desktop_flow --locked -- --ignored --test-threads=1
FORGECRADE_TEST_T3_BUNDLE="$T3_BUNDLE" cargo test -p forgecrade-t3 --test offline_t3 --locked -- --ignored --test-threads=1
FORGECRADE_TEST_T3_BUNDLE="$T3_BUNDLE" cargo test --locked -p forgecrade-t3 --lib labs_runtime_tests::pinned_m0_labs_review_and_cancellation -- --ignored --exact
FORGECRADE_OBSERVER_TEST_T3_BUNDLE="$T3_BUNDLE" cargo test --locked -p forgecrade-observer --test observed recovers_native_t3_0_1_16_synthetic_author_without_writing_receipt -- --ignored --exact
target/release/forgecrade-t3-check --bundle "$T3_BUNDLE"
FORGECRADE_LEGACY_CLI="$LEGACY_CLI" cargo test -p forgecrade-preview --locked --test preview compares_with_legacy_cli_in_both_directions -- --ignored --exact
```

Esegui i percorsi [Pilot](../crates/pilot/PORTING.md) e [Catalog](migration/PERFORMANCE.md) separatamente dalla batteria generale. Per la parte grafica segui il [protocollo nativo](migration/DESIGN.md). Contrassegna una piattaforma come avviata soltanto dopo aver osservato la finestra e il database inizializzato sul relativo host. Le pipeline distinte verificano i payload dei pacchetti e conservano i checksum. La qualifica completa richiede prove dell'operatore e delle tecnologie assistive sulle singole WebView.
