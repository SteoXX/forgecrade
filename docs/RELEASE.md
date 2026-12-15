# Pacchetti desktop

Le pipeline [Linux](../.github/workflows/desktop-linux.yml), [Windows](../.github/workflows/desktop-windows.yml) e [macOS](../.github/workflows/desktop-macos.yml) producono artifact temporanei della CI. Il nome include la versione Cargo, il sistema e l'architettura. Ogni set ha un file SHA-256 per controllare i byte scaricati. La verifica del checksum copre l'integrità della copia e la fiducia nella provenienza dipende dal run GitHub verificato.

| Formato | Contenuto e controllo |
| --- | --- |
| `forgecrade-<versione>-linux-x86_64.deb` | Eseguibili in `/usr/bin`, voce desktop con marchio e licenze in `/usr/share/doc/forgecrade`. La pipeline estrae e confronta i file e avvia il binario in Xvfb. |
| `forgecrade-<versione>-windows-x86_64.exe` | Installer Inno Setup per il singolo utente, eseguibili, icona, licenze e collegamento del menu Start. La pipeline prova installazione, confronto dei binari, avvio della finestra, apertura di SQLite e rimozione. |
| `forgecrade-<versione>-macos-<architettura>.app.zip` | Archivio con il bundle `ForgeCrade.app` e le risorse. La pipeline estrae l'archivio, confronta il bundle e controlla la finestra e il registro SQLite. |
| `forgecrade-<versione>-macos-<architettura>.dmg` | Immagine con lo stesso bundle e il collegamento ad Applicazioni. La pipeline verifica e monta in sola lettura l'immagine per confrontarne il contenuto. |

I pacchetti contengono l'applicazione e i comandi locali `forgecrade-preview` e `forgecrade-maintenance`. Il pacchetto Linux include anche `forgecrade-coda`, `forgecrade-pilot` e `forgecrade-observer` per le prove sintetiche offline e `forgecrade-t3-check` e `forgecrade-t3-sidecar` per il percorso con peer isolato. Il runtime T3 qualificato va predisposto separatamente. Le licenze degli asset sono incluse. Le icone native derivano dal logo vettoriale originale in `assets/mark.svg`. Il pacchetto Linux usa le librerie di sistema della distribuzione tramite l'ABI WebKitGTK. La compatibilità di un AppImage con questi prerequisiti e con l'isolamento richiede una verifica propria. Il formato Linux generato è il `.deb`.

## Installazione e disinstallazione

- **Linux.** Installa il file locale con `sudo apt install ./forgecrade-1.0.0-rc.1-linux-x86_64.deb`. Avvia **ForgeCrade** dal menu o con `forgecrade`. Rimuovi i file installati con `sudo apt remove forgecrade`.
- **Windows.** Avvia il `.exe` sul sistema x64 con WebView2 Evergreen. Apri **ForgeCrade** dal menu Start. Disinstalla da **Impostazioni → App → App installate**. I comandi di manutenzione sono nella directory d'installazione accanto all'applicazione.
- **macOS.** Usa l'immagine per la tua architettura. Montala, trascina `ForgeCrade.app` in Applicazioni e aprila. Puoi anche estrarre il bundle dall'archivio ZIP. I comandi di manutenzione sono in `ForgeCrade.app/Contents/MacOS/`. Per rimuovere l'app elimina il bundle da Applicazioni e smonta l'immagine.

La rimozione del pacchetto conserva i dati utente. Prima di rimuovere manualmente le directory dati, verifica le copie necessarie per conservare journal e ricevute.

## Firma digitale e pubblicazione

Gli artifact della migrazione sono destinati a verifiche su host di prova. Il workflow Windows non usa certificati Authenticode. SmartScreen e i criteri locali possono impedire l'esecuzione di un file di prova. Un futuro rilascio Windows richiede certificato, infrastruttura di firma e verifica del timestamp.

I bundle macOS della CI sono privi di firma Developer ID e notarizzazione. Il linker Apple può aggiungere la firma ad hoc tecnica richiesta dai binari arm64. La qualifica per distribuzione richiede firma di applicazione e degli eseguibili inclusi con Developer ID, hardened runtime, notarizzazione e staple da un account Apple autorizzato. Gatekeeper può bloccare la normale apertura degli artifact della CI.

Le pipeline non creano release, tag o distribuzioni pubbliche. Prima di predisporre un rilascio, verifica gli artifact e le prove native sull'esatto commit candidato. Vedi [Build](BUILD.md) per generare e ispezionare un pacchetto locale.
