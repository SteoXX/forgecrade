# Ambiente di sviluppo

Usa un checkout separato e segui [Build](BUILD.md). Rustup legge la versione 1.99.1 e i componenti in `rust-toolchain.toml`. Le librerie GTK e WebKitGTK servono per compilare il desktop Linux. Il dominio e SQLite si possono verificare separatamente su una macchina senza display.

```sh
cargo metadata --locked --format-version 1 --no-deps
cargo test --locked -p forgecrade-domain -p forgecrade-persistence
cargo test --locked -p forgecrade-application --test desktop_flow
cargo build --workspace --locked
cargo run --locked -p forgecrade-desktop
```

Il build del workspace produce anche i comandi ausiliari. Per provare l'eseguibile usa un profilo vuoto e un checkout sintetico privo di remoti. `FORGECRADE_DATA_DIR` sceglie la directory di stato stessa. Il percorso deve essere assoluto. Su Unix i permessi della directory sono riservati al proprietario. Su Windows usa una directory privata del tuo utente, con ACL ereditata. Su macOS WKWebView può conservare dati nell'archivio di sistema. Per isolamento completo delle prove usa un utente effimero.

```sh
FORGECRADE_DATA_DIR="$(mktemp -d)" cargo run --locked -p forgecrade-desktop
```

```powershell
$env:FORGECRADE_DATA_DIR = Join-Path $env:LOCALAPPDATA ("ForgeCradeTest-" + [guid]::NewGuid())
cargo run --locked -p forgecrade-desktop
Remove-Item Env:FORGECRADE_DATA_DIR
```

## Come orientarsi

- Per un'azione del progetto parti dal tipo in `crates/application/src/lib.rs` e dal suo gestore. Aggiungi la transizione al dominio e al replay prima di renderla selezionabile. Verifica progetto errato, versione già consumata, riavvio e invio duplicato.
- Per un controllo del codice verifica [runtime](../crates/runtime/PORTING.md) e la capacità dell'host. Usa path nativi fino al confine di serializzazione. Per ogni nuova operazione esterna definisci a chi appartiene il processo, cosa succede all'interruzione e come si recuperano le prove.
- Per una schermata modifica i componenti in `apps/desktop/src` e i token di `apps/desktop/assets`. Ripeti il [confronto visivo](migration/DESIGN.md) con testi ed errori rappresentativi. Mantieni i controlli bloccati fino all'esito persistito.
- Per manutenzione, chiudi la finestra e usa la [CLI dedicata](../crates/application/MAINTENANCE.md) sul profilo sintetico. Leggi la [procedura di recupero](migration/RUST-MIGRATION.md) prima di intervenire sullo storico.
- Per riprodurre le prove precedenti usa lo SHA del [checkpoint](migration/PRE-MIGRATION-CHECKPOINT.md) in una seconda directory. Le istruzioni storiche dipendono dai toolchain di quella revisione. Il workspace desktop ignora `legacy/`.

Esegui i [controlli](TESTING.md). Il riferimento per nuovi contributi è [CONTRIBUTING](../CONTRIBUTING.md). Per le decisioni sulle issue vedi [orchestratore](ORCHESTRATOR.md).
