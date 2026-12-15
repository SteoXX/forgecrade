# Ripresa dello sviluppo funzionale

Leggere il [checkpoint](PRE-MIGRATION-CHECKPOINT.md) e verificare lo stato reale di main, della PR di migrazione e della [draft 31](https://github.com/SteoXX/forgecrade/pull/31). Sviluppo funzionale sospeso fino al completamento e all'approvazione della migrazione. Conservare la draft separata e le sue prove. Nessuna approvazione di un vecchio run autorizza una nuova esecuzione.

Ripartire da #23 se ancora aperta, confrontando i sei commit con la base documentata, la review indipendente, il veto verificabile, i limiti di correzione, la QA sullo SHA finale e il consumo singolo della decisione prima della ref privata. Verificare su fixture nuove anche stop, crash e riconciliazione. Dopo l'accettazione rivalutare #24 e #26. Il confronto live #25 resta un gate umano distinto.

Istruzioni sullo stack storico in M0–M17 restano valide per riprodurre la baseline in una copia isolata. La destinazione è un workspace Cargo con UI desktop in-process. Restano valide le decisioni sul runtime esterno e le regole operative degli ADR 001 e 002.
