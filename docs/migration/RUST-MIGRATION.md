# Migrazione dal servizio locale al desktop

La base è [204c451](https://github.com/SteoXX/forgecrade/tree/204c451cc65299db1721692c6fab1f063d06cfd9). Il [checkpoint](PRE-MIGRATION-CHECKPOINT.md) distingue l'ultimo lavoro integrato dalla bozza #31. Questa migrazione riguarda il software già presente sulla base. Nessuna issue di roadmap viene chiusa dal cambio di stack.

## Destinazioni

| Responsabilità precedente | Implementazione attiva |
| --- | --- |
| Route React e rappresentazione browser | Componenti Dioxus in `apps/desktop`. L'app si apre su Progetti Git. Demo e fixture sono separate. |
| Fastify, chiamate HTTP ed eventi SSE | Client applicativo in-process e refresh delle proiezioni confermate. |
| Pacchetti dei contratti e del motore | Tipi, replay e scheduler Rust. I profili conservano regole distinte. |
| SQLite e snapshot Node | rusqlite con SQLite incorporato e archivio verificato. Journal preview separato. |
| Launcher e bridge | Processi controllati dal runtime Rust. Il peer T3 opera senza rete. Le operazioni live restano indisponibili. |
| Packaging web | Tre workflow nativi. La landing, le entry web e la loro pipeline sono state ritirate. |

Le scelte di stack sono negli [ADR 003](../ADR-003.md) e [004](../ADR-004.md). La [matrice](PARITY-MATRIX.md) mappa i singoli test e assegna lo stato di ciascuna sostituzione. `legacy/` conserva solo materiale di confronto fuori dal workspace e dai pacchetti. Per rieseguire la versione web completa estrarre lo SHA di base in una directory privata nuova. Il contenuto spostato sul branch non rappresenta una seconda distribuzione.

## Dati e prova di aggiornamento

La directory predefinita è `ProjectDirs::from("io", "ForgeCrade", "ForgeCrade").data_local_dir()/state`. Su Linux corrisponde normalmente a `$XDG_DATA_HOME/forgecrade/state` con fallback nella directory dati dell'utente. Il desktop non scandisce checkout o vecchie directory private. La selezione esplicita tramite `FORGECRADE_DATA_DIR` riguarda un solo profilo. La sottodirectory `webview` mantiene i file del renderer separati dai journal dove il backend di sistema lo consente.

1. Per provare l'aggiornamento usare una **copia sintetica**. Fermare gli scrittori e accertarsi che i worker siano conclusi. Conservare una copia coerente intatta, incluse evidenze, worktree controllati e journal ausiliari. Una copia del solo file SQLite mentre ci sono transazioni WAL non costituisce un backup.
2. Creare un secondo profilo privato. Mantenere il nome originale `state.sqlite` con gli eventuali file associati. Un profilo nuovo usa `forgecrade.sqlite`. La presenza dei due nomi o di file ausiliari concorrenti impedisce la selezione. Per Invoice rimane possibile leggere il journal dedicato dei profili precedenti. Il percorso corrente usa il registro principale.
3. Dalla build release, con desktop chiuso, eseguire `target/release/forgecrade-maintenance --state-dir "$COPY" inspect` e `target/release/forgecrade-maintenance --state-dir "$COPY" backup-check`. Confrontare versione, sequenze, conteggi, digest e decisioni. La CLI di consultazione lavora su copie. La preview richiede il [formato v2](../../crates/preview/README.md) e ha un lock distinto.
4. Avviare il desktop con `FORGECRADE_DATA_DIR="$COPY" target/release/forgecrade`. Lo schema principale accetta le migrazioni fino alla v5. Verificare su dati noti la seconda apertura e una richiesta con ricevuta mancante. L'avvio riconcilia soltanto prove coerenti. I progetti senza associazione nativa restano consultabili finché l'operatore non seleziona un checkout con identità corrispondente. Non attribuire una directory in base al nome.
5. Con desktop chiuso, eseguire `target/release/forgecrade-maintenance --state-dir "$COPY" snapshot local` e `target/release/forgecrade-maintenance --state-dir "$COPY" restore local DIGEST` come descritto in [Manutenzione](../../crates/application/MAINTENANCE.md). Il digest proviene dalla cattura. L'archivio v2 lega il fingerprint ai byte del backup principale. Per gli archivi v1 si verificano anche il replay e il fingerprint logico originale, conservando l’ordine dei campi dei workflow Testo. Il test di compatibilità `restores_original_text_workflows_without_operational_authority` legge da `FORGECRADE_V1_TEXT_SNAPSHOTS` tre percorsi di snapshot v1 sintetici separati secondo la piattaforma, nell’ordine pausa, attesa di decisione e consegna. Il ripristino produce uno storico separato con metadati e repository bare, senza worker attivi né nuova autorità di consegna.

## Rollback e rimozione progressiva

In caso di errore fermare l'app e conservare intatto il profilo di prova. Tornare alla revisione originale con la copia coerente precedente. Eventuali nuovi effetti Git richiedono un confronto tra ref e ricevute prima di qualsiasi azione. Non sovrascrivere l'originale e non ripetere una richiesta dall'esito incerto. Le copie di backup non migrano le credenziali.

Il ritiro finale dei riferimenti React, Node, TypeScript, pnpm e Python dipende dal confronto delle righe aperte e dalla conservazione di fixture, licenze e test equivalenti. Prima di ogni rimozione rieseguire i controlli in un checkout pulito e verificare il contenuto dei pacchetti. La [PR 32](https://github.com/SteoXX/forgecrade/pull/32) resta in bozza fino al completamento del contratto.
