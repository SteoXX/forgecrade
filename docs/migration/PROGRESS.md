# Registro di migrazione

I codici MIG riguardano il porting. Le issue di prodotto rimangono nel tracker.

| Fase | Stato al 15 dicembre 2026 | Riscontro |
|---|---|---|
| MIG-00 | Completata | `31d35d7` su `204c451`, SHA remoto verificato. #31 separata. |
| MIG-01 | In corso | Confronto suite legacy in copia isolata, inventario, contratti e riferimenti visivi. |
| MIG-02 e 03 | Prossime | Workspace Cargo, toolchain fissata, dipendenze desktop, controlli. |
| MIG-04 e 05 | Analisi | Dominio per profilo, compatibilità dei journal principali v1–5 e preview v2. |
| MIG-06 a 12 | Da eseguire | Git, runtime, motore, T3, desktop, piattaforme, parità, pacchetti. |
| MIG-13 | Condizionata | Rimuovere solo le unità sostituite e verificate. |
| MIG-14 e 15 | Da eseguire | Review indipendente, correzioni, documenti, push e PR senza merge. |

I pacchetti di sviluppo GTK e WebKitGTK mancano sull'host. Estratti da pacchetti Ubuntu in una directory temporanea insieme a Xvfb senza modifiche al sistema. Nextest, cargo-deny e cargo-llvm-cov provengono dai rispettivi archivi ufficiali con digest verificati. La CI originale verde include 78 esclusioni. Prossimo riscontro richiesto, confronto sulla stessa fixture indipendentemente dal trasporto.

## 02:10 CET · Collegamento dei componenti

- MIG-01 inventario salvato in `f7af646`. Sulla copia del commit di partenza, entrambe le migrazioni a v5, lint, formato e build riusciti. Test originali locali 5 + 12 + 11 + 324 senza esclusioni. Browser con CAPTURE, 68 verifiche originali e 18 passaggi di cattura supplementari superati, 20 saltati (4 live, 16 varianti mobili del peer). 95 immagini in spazio temporaneo privato. Vedi [design](DESIGN.md).
- MIG-02 e 03, prima base Cargo in `df5ca34`. Toolchain fissata, lock di processo e preferenze. Due test e Clippy verdi sul crate platform. Corretto conflitto GTK tra versioni del selettore file adottando la stessa versione di Dioxus Desktop con XDG Portal. Dipendenze desktop compilate su Linux in debug e release.
- MIG-04 a 12 in corso per aree disgiunte. L'interfaccia applicativa riceve un comando insieme a progetto e versione visualizzati. SQLite conferma la prenotazione prima di ogni controllo. La conferma dell'esito ha una ricevuta durable separata. Il desktop conserva le fixture in un archivio separato e non esegue inferenze.
- Prossimo riscontro, integrare e compilare insieme i crate e provare il ciclo Git → richiesta → chiarimento → verifica → riavvio. La precedente suite e le sue sorgenti restano fino alla verifica di parità.
