# Ripresa dello sviluppo funzionale

Leggere il [checkpoint](PRE-MIGRATION-CHECKPOINT.md) e verificare lo stato reale di main, della PR di migrazione e della [draft 31](https://github.com/SteoXX/forgecrade/pull/31). Sviluppo funzionale sospeso fino al completamento e all'approvazione della migrazione. Conservare la draft separata e le sue prove. Nessuna approvazione di un vecchio run autorizza una nuova esecuzione.

Ripartire da #23 se ancora aperta, confrontando i sei commit con la base documentata, la review indipendente, il veto verificabile, i limiti di correzione, la QA sullo SHA finale e il consumo singolo della decisione prima della ref privata. Verificare su fixture nuove anche stop, crash e riconciliazione. Dopo l'accettazione rivalutare #24 e #26. Il confronto live #25 resta un gate umano distinto.

Istruzioni sullo stack storico in M0–M17 restano valide per riprodurre la baseline in una copia isolata. La destinazione è un workspace Cargo con UI desktop in-process. Restano valide le decisioni sul runtime esterno e le regole operative degli ADR 001 e 002.

## Riprendere il porting

1. Controllare [PR 32](https://github.com/SteoXX/forgecrade/pull/32), SHA remoti, worktree e cambi locali. Leggere [progressi](PROGRESS.md), [matrice](PARITY-MATRIX.md) e [rapporto finale](FINAL-REPORT.md). Per le integrazioni OS verificare le quattro combinazioni di [piattaforma e CPU](PLATFORM-MATRIX.md).
2. Riprodurre il primo contratto aperto in una directory sintetica secondo [Testing](../TESTING.md). Confrontare con lo SHA del checkpoint. Partire da [T3](../../crates/t3/PORTING.md) per sessioni e ricevute, [application](../../crates/application/src/lib.rs) per comandi, [desktop](../../apps/desktop/src) per UI e [Git](../../crates/git/src) per le ref. I vecchi riferimenti si trovano sotto `legacy/`.
3. Dopo approvazione della migrazione, confrontare `git log 2a8ebdb..6d4f785` con i cambi effettivi della #31. Per il porting di #23 la superficie è [Coda](../../crates/coda/PORTING.md) e il suo [journal](../../crates/preview/src/execution.rs). Partire da Q1 e Q2 fino a QA. Riprendere review e consegna soltanto su mandato dell'operatore.
