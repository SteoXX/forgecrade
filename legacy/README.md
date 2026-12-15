# Corpus di confronto temporaneo

Questa directory conserva le implementazioni di riferimento e i test necessari alle righe ancora aperte della [matrice](../docs/migration/PARITY-MATRIX.md). È esclusa dal workspace Cargo, dai tre pacchetti e dai workflow di build. Il client desktop non legge questi file. Non installare questo stack per usare ForgeCrade.

Il punto di ingresso del sito, la landing, la configurazione di distribuzione web e la vecchia CI sono ritirati. Restano componenti React, server e adattatori storici, launcher esercitato dai test del motore, fixture, bridge Python e manifest dell'oracolo. Non eseguire questi servizi. Per rimuovere un'unità servono la sua sostituzione e prove di equivalenza, inclusi i percorsi di errore.

Per ripetere una prova completa in una directory temporanea vuota usare la [baseline integrale](https://github.com/SteoXX/forgecrade/tree/204c451cc65299db1721692c6fab1f063d06cfd9), che conserva anche layout e dipendenze del banco Playwright. I riferimenti ai percorsi originali nei documenti delle milestone e nei test differenziali usano quella revisione. Impiegare solo fixture sintetiche e disabilitare i profili live.
