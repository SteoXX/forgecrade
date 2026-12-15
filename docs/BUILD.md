# Compilare e avviare ForgeCrade

Installa [Rustup](https://rustup.rs/) e usa un checkout pulito. Cargo legge `rust-toolchain.toml`, che fissa la toolchain e i componenti condivisi con la CI. Usa il lockfile incluso. Gli strumenti di compilazione e i prerequisiti nativi dipendono dal sistema. Consulta [Piattaforme](PLATFORMS.md).

## Linux x86_64 su Ubuntu e Debian compatibili

Su Ubuntu 24.04, la base usata dalla pipeline Linux, installa le librerie GTK e WebKitGTK con i relativi file di sviluppo.

```sh
sudo apt-get update
sudo apt-get install build-essential pkg-config git libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev libxdo-dev
cargo build --workspace --release --locked
cargo run --release --locked -p forgecrade-desktop
```

Per eseguire le prove dei profili che usano JavaScript nel repository sintetico servono anche `bubblewrap`, `util-linux` per `prlimit` e un `/usr/bin/node` che supporti i controlli previsti. Installa `nodejs` per tali prove. Per Coda puoi anche selezionare un eseguibile Node fidato con `FORGECRADE_CODA_NODE` (percorso assoluto canonico) e `FORGECRADE_CODA_NODE_SHA256` (digest esadecimale verificato separatamente). La selezione richiede entrambi i valori e un eseguibile ELF senza permessi di scrittura di gruppo o pubblici. Coda verifica la versione in isolamento e include il digest nel fingerprint. Il worker usa una copia privata in sola lettura, senza esporre la directory di installazione. Un cambio di runtime richiede un nuovo piano. Node serve come esecutore opzionale del progetto analizzato. Il binario ForgeCrade e la sua interfaccia funzionano con lo stack Rust e WebKitGTK.

Per costruire il pacchetto installa anche `dpkg-dev` e `desktop-file-utils`. Passa la versione dichiarata dal workspace. Lo script include `forgecrade`, `forgecrade-preview`, `forgecrade-maintenance`, `forgecrade-t3-sidecar`, `forgecrade-t3-check`, `forgecrade-coda`, `forgecrade-pilot` e `forgecrade-observer` dalla stessa directory di build. Il build dell'intero workspace produce tutti gli eseguibili richiesti.

```sh
bash packaging/linux/package.sh target/release/forgecrade 1.0.0-rc.1 target/packages
```

Per la prova di avvio in una sessione X11 isolata servono `xvfb`, `xauth` e `xdotool`.

```sh
xvfb-run -a bash packaging/linux/smoke.sh target/packages/forgecrade-1.0.0-rc.1-linux-x86_64.deb
```

## Windows x86_64

Installa [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/) con il workload **Desktop development with C++** e il Windows SDK. Installa Rustup per x64 MSVC. La finestra richiede il [runtime Microsoft Edge WebView2 Evergreen](https://developer.microsoft.com/microsoft-edge/webview2/).

```powershell
cargo build --workspace --release --locked
cargo run --release --locked -p forgecrade-desktop
```

Per il pacchetto usa [Inno Setup](https://jrsoftware.org/isinfo.php) 6.3 o successivo e PowerShell 7. Lo script cerca `ISCC.exe` nel `PATH` oppure nella directory predefinita di Inno Setup 6.

```powershell
./packaging/windows/package.ps1 -Binary target/release/forgecrade.exe -Version 1.0.0-rc.1 -OutputDirectory target/packages
```

La pipeline prova installazione, contenuto e disinstallazione su un utente temporaneo del runner. Lo script di prova usa la stessa identità applicativa dell'installazione normale. Usalo solo su un account di test senza installazioni ForgeCrade.

## macOS Apple Silicon e Intel

Installa gli strumenti da riga di comando di Xcode con `xcode-select --install`, poi Rustup per l'architettura nativa. L'app usa WebKit di sistema. Per il pacchetto servono anche gli strumenti Apple `vtool`, `lipo`, `ditto` e `hdiutil`.

```sh
cargo build --workspace --release --locked
cargo run --release --locked -p forgecrade-desktop
bash packaging/macos/package.sh target/release/forgecrade 1.0.0-rc.1 "$(uname -m)" target/packages
```

Per costruire un singolo bundle Universal prepara i due target sullo stesso SDK macOS. Unisci i tre eseguibili e verifica le architetture prima del packaging. La pipeline ordinaria qualifica separatamente le build native.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --workspace --release --locked --target aarch64-apple-darwin
cargo build --workspace --release --locked --target x86_64-apple-darwin
mkdir -p target/universal
for executable in forgecrade forgecrade-preview forgecrade-maintenance; do
    lipo -create "target/aarch64-apple-darwin/release/$executable" \
        "target/x86_64-apple-darwin/release/$executable" -output "target/universal/$executable"
    lipo -verify_arch arm64 x86_64 "target/universal/$executable"
done
bash packaging/macos/package.sh target/universal/forgecrade 1.0.0-rc.1 universal target/packages
```

## Controlli Cargo

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --doc --locked
cargo nextest run --workspace --locked
cargo build --workspace --release --locked
cargo deny check
cargo doc --workspace --no-deps --locked
```

Per controllare le dipendenze inutilizzate installa `cargo install --locked --version 0.10.1 cargo-machete`. Per riprodurre le versioni della CI, usa cargo-nextest 0.9.154 e cargo-deny 0.22.3. Per la copertura usa cargo-llvm-cov 0.9.4 e aggiungi `llvm-tools-preview` con `rustup component add llvm-tools-preview`. La CI esegue la copertura con avvio manuale. I controlli usano dati sintetici.

```sh
mkdir -p target/coverage
cargo llvm-cov --workspace --locked --lcov --output-path target/coverage/lcov.info
cargo llvm-cov report --summary-only > target/coverage/summary.txt
```

Per provare l'esecuzione confinata delle suite runtime, Minutes, Pilot, observer, Testo e Coda, abilita `sandbox_tests` avviando manualmente **Desktop Linux**. Il runner deve già consentire namespace utente non privilegiati per Bubblewrap, supportare `--tmp-overlay` per Observer e avere `prlimit` e `/usr/bin/node`. La pipeline segnala l'assenza dei prerequisiti e non cambia le politiche dell'host. Su un host qualificato puoi ripetere localmente le stesse prove con questi comandi.

```sh
cargo test -p forgecrade-runtime -p forgecrade-minutes -p forgecrade-pilot --tests --all-features --locked -- --ignored
cargo test -p forgecrade-observer --test observed --all-features --locked recovers_missing_receipt_through_native_read_only_overlay -- --ignored --exact
FORGECRADE_REQUIRE_TEXT_SANDBOX=1 FORGECRADE_REQUIRE_CODA_SANDBOX=1 cargo test -p forgecrade-text -p forgecrade-coda --all-features --locked
```
