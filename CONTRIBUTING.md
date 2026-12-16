# Contribuire a ForgeCrade

Parti dallo [stato del progetto](docs/STATUS.md) e verifica l'issue, le dipendenze e la base Git. La migrazione desktop ha un [contratto di parità](docs/migration/PARITY-CONTRACT.md) separato dalla roadmap. Concorda le modifiche ai contratti prima di cambiare i formati durevoli.

1. Usa un branch isolato, conserva le modifiche esistenti e installa i [prerequisiti](docs/BUILD.md). Cargo sceglie la toolchain del repository.
2. Riproduci il caso su dati sintetici. Per un bug aggiungi una regressione che fallisca prima della correzione. Per un nuovo formato copri anche lettura dello storico, versione futura e interruzione.
3. Mantieni i confini descritti in [Architettura](docs/ARCHITECTURE.md). Documenta errori pubblici e limiti di piattaforma. Se cambi la UI verifica la finestra nativa, il focus, i due temi e le dimensioni ridotte.
4. Segui [Testing](docs/TESTING.md). Esamina la diff e il contenuto dell'indice. Escludi database, percorsi privati, log, archivi, credenziali e build. Accompagna le nuove dipendenze con licenza, motivazione, feature e aggiornamento di Cargo.lock.
5. Crea commit Conventional Commits circoscritti. Nella PR indica SHA, risultati, host, esclusioni e criteri aperti. Collega ogni cambiamento di parità alla relativa riga. Mantieni la bozza finché restano criteri bloccanti.

Le operazioni con effetti esterni e i test a pagamento richiedono un mandato esplicito. Per lo sviluppo assistito sono disponibili [AGENTS.md](AGENTS.md) e il [runbook](docs/ORCHESTRATOR.md). I problemi che coinvolgono dati privati vanno comunicati in un canale riservato del progetto, con una riproduzione sintetica.
