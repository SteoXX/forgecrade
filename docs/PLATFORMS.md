# Piattaforme desktop

| Sistema | Target e ambiente CI | WebView | Formato |
| --- | --- | --- | --- |
| Linux x86_64 | `x86_64-unknown-linux-gnu`, Ubuntu 24.04 | GTK 3 e WebKitGTK 4.1 | Pacchetto Debian `.deb` |
| Windows x86_64 | `x86_64-pc-windows-msvc`, Windows Server 2025 | Microsoft Edge WebView2 Evergreen | Installer utente `.exe` |
| macOS Apple Silicon | `aarch64-apple-darwin`, macOS 15 | WKWebView di sistema | `.app.zip` e `.dmg` |
| macOS Intel | `x86_64-apple-darwin`, macOS 15 Intel | WKWebView di sistema | `.app.zip` e `.dmg` |

I target fanno riferimento alle piattaforme per cui esiste una pipeline. Gli esiti per singola revisione si rileggono nella [matrice di qualifica](migration/PLATFORM-MATRIX.md) e nei relativi run. Consulta la [lista dei runner GitHub](https://docs.github.com/en/actions/reference/runners/github-hosted-runners) per architetture e disponibilità. Il build target, l'apertura della finestra e la verifica completa dei flussi sono prove distinte.

## Dipendenze per l'uso

- **Linux.** Serve un ambiente desktop con le librerie pubblicate dalla distribuzione. Il pacchetto dichiara le dipendenze condivise in base ai simboli usati dalla build. GTK 3 gestisce le conferme e i selettori nativi anche in assenza del portale XDG. Installa Git nativo per il registro repository.
- **Windows.** Serve Windows x64 con [WebView2 Evergreen](https://developer.microsoft.com/microsoft-edge/webview2/) e Git for Windows per le funzioni Git. Installa WebView2 tramite il programma Microsoft se manca. Per un eventuale errore di librerie MSVC assenti, installa il [Visual C++ Redistributable x64](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist). Il setup ForgeCrade mantiene l'installazione per utente.
- **macOS.** Serve WebKit fornito dal sistema. Per le funzioni Git installa Command Line Tools se `/usr/bin/git` non è già utilizzabile. Il minimo di sistema dichiarato dal bundle deriva dai binari. Le prove su versioni precedenti ai runner sono attività di qualifica separate.

## Isolamento dei comandi

Il supporto della WebView e quello dell'esecutore sono distinti. I controlli dei progetti che eseguono codice richiedono un ambiente di isolamento qualificato. Il percorso corrente usa Bubblewrap con namespace, rete isolata, montaggi controllati e limiti di processo su Linux. Windows e macOS espongono il blocco delle operazioni che richiedono questa sandbox. Anche un host Linux senza i prerequisiti riceve un esito di indisponibilità. L'installazione desktop e la navigazione dei dati locali non richiedono questi componenti.

Il pacchetto Linux include gli strumenti offline `forgecrade-coda`, `forgecrade-pilot` e `forgecrade-observer`. Per l'esecuzione delle fixture servono i prerequisiti della sandbox. I comandi `forgecrade-preview` e `forgecrade-maintenance` sono inclusi anche negli artifact Windows e macOS.

T3 Code è un runtime esterno. Le prove di migrazione usano peer e repository sintetici. Le capacità T3 disponibili, i profili qualificati e i limiti di questa revisione sono registrati nella [matrice di parità](migration/PARITY-MATRIX.md).

## Dati locali

SQLite e le preferenze sono specifici dell'utente. ForgeCrade sceglie la directory dati locale con le convenzioni di ciascuna piattaforma. La directory deve essere privata e scrivibile dall'utente dell'app. Usa copie isolate per prove, trasferimenti o ispezioni di database precedenti.
