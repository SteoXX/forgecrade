# ForgeCrade Desktop

ForgeCrade aiuta a trasformare una richiesta in un piano verificabile per un repository Git locale. Il desktop mostra la revisione di partenza, il lavoro svolto, gli esiti di test e review e il diff finale. La consegna richiede una decisione sulla revisione esatta e usa una ref privata.

**Migrazione in corso.** Il branch Rust è in revisione. Il percorso locale completo è stato provato su Linux con fixture sintetiche. Windows e macOS hanno pipeline dedicate. Le operazioni prive di un isolamento qualificato restano bloccate. Il [rapporto di migrazione](docs/migration/FINAL-REPORT.md) distingue ciò che è verificato dai requisiti ancora aperti.

## Avvio

Installa Rustup e i [prerequisiti nativi](docs/BUILD.md) del tuo sistema. Esegui dalla root del checkout.

```sh
cargo build --workspace --release --locked
cargo run --release --locked -p forgecrade-desktop
```

La finestra Dioxus usa la WebView del sistema. Interfaccia e motore comunicano con chiamate Rust. Per compilare e aprire la finestra bastano Cargo e le librerie native. Git serve per registrare i progetti. I controlli che eseguono moduli JavaScript del progetto richiedono anche l'interprete per quei file e una sandbox supportata. T3 Code 0.1.16 è esterno e opzionale.

## Primo percorso di prova

1. Apri **Progetti Git** e scegli un checkout di prova locale e autonomo. La radice può contenere spazi e Unicode. Il nome finale segue il contratto di registrazione storico, con lettere ASCII, cifre, punto, trattino o underscore e primo carattere alfanumerico.
2. Scegli branch e profilo, inserisci richiesta e criteri. Il profilo Testo opera sulla coppia di file supportata. L'autorizzazione di un controllo riguarda il commit mostrato.
3. Controlla il piano e le evidenze. Prima di autorizzare la ref privata verifica SHA, scadenza, diff e destinazione. Un esito dubbio richiede riconciliazione.
4. Per esercitarti senza un tuo checkout usa **Fixture**. La **Demo** visualizza una simulazione separata. Il desktop non invia richieste a un provider reale.

Per consultare lo storico Atlas usa **Workspace**. La prima visita mostra un registro vuoto su un profilo nuovo. Aprire e aggiornare **Fixture → Archivio M1** legge soltanto lo storico. Se il registro è vuoto, **Inizializza fixture Atlas** crea i tre casi sintetici. Per run sospese o in corso, **Riconcilia ricevute esistenti** verifica le prove disponibili senza creare run o ripetere invii. **Fixture → Pilot** apre la prova M15. Su Linux x86-64, **Fixture → T3 Code** permette di scegliere un bundle 0.1.16 già estratto e verificare M2 e Invoice offline con il peer Rust. Il programma non scarica il runtime.

Con lo stesso bundle e una sandbox supportata, **Avvia Invoice T3 offline** conserva il piano tra sessioni. **Avvia Minutes T3 offline** autorizza autore e revisore della fixture. Nel profilo Testo, per le proposte T3 validate sulla coppia standard `index.mjs` e `index.test.mjs`, **Avvia i tre ruoli T3 offline** richiede un consenso separato. Il profilo alternativo `label.mjs` rimane locale. Dopo un’interruzione, **Riconcilia Minutes T3 offline** riprende le fasi documentate senza ripetere turni incerti. Per Invoice, **Verifica consegna** controlla una ref già pubblicata senza avviare T3. Tutti questi percorsi usano sostituti sintetici senza rete. La consegna richiede una decisione sul candidato verificato. Vedi [Verifica T3](crates/t3/PORTING.md). Per le istruzioni sulle copie storiche vedi [Migrazione dei dati](docs/migration/RUST-MIGRATION.md).

## Documentazione

- [Build](docs/BUILD.md), [piattaforme](docs/PLATFORMS.md) e [distribuzione](docs/RELEASE.md)
- [Architettura](docs/ARCHITECTURE.md), [sviluppo](docs/DEVELOPMENT.md), [test](docs/TESTING.md) e [contributi](CONTRIBUTING.md)
- [Manutenzione e ripristino](crates/application/MAINTENANCE.md), [pilot](crates/pilot/PORTING.md), [preview](crates/preview/README.md), [Coda](crates/coda/PORTING.md) e [T3](crates/t3/PORTING.md)
- [Stato](docs/STATUS.md), [roadmap](docs/ROADMAP.md), [checkpoint](docs/migration/PRE-MIGRATION-CHECKPOINT.md) e [ripresa](docs/migration/RESUME-DEVELOPMENT.md)

La prima implementazione usava React, TypeScript, Node e bridge Python. La [baseline integrata](https://github.com/SteoXX/forgecrade/tree/204c451cc65299db1721692c6fab1f063d06cfd9) ne conserva la distribuzione originale. I [riferimenti temporanei](legacy/README.md) sono esclusi da build e pacchetti Rust.
