# Architettura desktop

Il workspace comprende 16 librerie e l'applicazione in `apps/desktop`. Le responsabilità seguono i confini delle operazioni che l'utente può verificare. Le decisioni sul prodotto rimangono negli [ADR 001](ADR-001.md) e [002](ADR-002.md). Gli [ADR 003](ADR-003.md) e [004](ADR-004.md) descrivono l'esecuzione desktop.

| Modulo | Responsabilità |
| --- | --- |
| [desktop](../apps/desktop/src/main.rs) | Finestra Dioxus, input e focus, dialoghi di sistema, temi, clipboard e proiezioni per schermata. |
| [application](../crates/application/src/lib.rs) | Sessione esclusiva, comandi contestuali, letture, notifiche, manutenzione e coordinamento delle operazioni. |
| [domain](../crates/domain/src) | Identità, eventi, replay, invarianti di transizione, selezione del piano e attività eseguibili. |
| [persistence](../crates/persistence/src) e [archive](../crates/archive/src) | Schema, transazioni, proiezioni e backup. Composizione con pacchetti Git, manifest e ricevute per il ripristino storico. |
| [git](../crates/git/src) | Ispezione repository, identità del checkout, oggetti e worktree, controllo dei diff e pubblicazione su ref privata. |
| [platform](../crates/platform/src/lib.rs) e [runtime](../crates/runtime/src) | Directory, lock, preferenze, preflight, isolamento, limiti, cancellazione e processi. |
| [t3](../crates/t3/PORTING.md) e [observer](../crates/observer/README.md) | Adapter T3, processi esterni e prove su copie. L'osservazione di un tentativo non lo autorizza di nuovo. |
| [task](../crates/task/src), [invoice](../crates/invoice/src), [minutes](../crates/minutes/src), [text](../crates/text/src) | Profili distinti con piani, livelli di autorità, e prove differenti. |
| [preview](../crates/preview/README.md), [coda](../crates/coda/PORTING.md), [pilot](../crates/pilot/PORTING.md) | Comandi locali per preview M17, grafo fino alla QA, pilot e confronti ripetibili. |

## Dall'azione alla conferma

1. Il renderer passa un `Command` o un'operazione tipizzata al `Client` nello stesso processo. Il progetto e la versione visualizzata accompagnano gli effetti contestuali. Le viste rileggono lo stato persistito dopo le notifiche `watch`. Il contatore di invalidazione può saltare aggiornamenti intermedi. Il journal di audit rimane ordinato.
2. La sessione apre SQLite sotto lock del sistema operativo. Le operazioni sincrone usano il pool bloccante. La prenotazione di un lavoro esterno termina prima della chiamata. Le attese di I/O per i controlli e il calcolo del piano lasciano disponibile la sessione per lo stop.
3. Il profilo fissa il commit sorgente e il perimetro di scrittura. Il runner verifica le capacità e applica limiti di concorrenza, tempo e output. Un controllo indisponibile resta tale. Per T3, `ProviderAdapter` separa i comandi e le osservazioni dal processo esterno. Le prove offline usano un peer sintetico confinato.
4. Per un esito incerto si verifica la ricevuta con le identità della prenotazione. Una risposta duplicata non aggiunge una seconda transizione. In assenza di prova coerente il tentativo resta sospeso. Un gate valuta l'azione precisa, il candidato, la versione e la scadenza. La consegna sul checkout registrato usa una ref privata e preserva indice e branch di lavoro.
5. Le operazioni di manutenzione condividono il lock con il desktop. La lettura ispettiva usa copie private. La verifica di un singolo file SQLite elimina la copia temporanea al termine. Il ripristino da archivio crea un nuovo storico consultabile. La sua esistenza non riattiva worker, approvazioni o sessioni.

## Confini di fiducia

Separare lo stato locale, i checkout registrati e i repository temporanei delle fixture. Il desktop mostra i dati necessari alla decisione. La diagnostica strutturata `tracing` è filtrata ai target dell'applicazione e riporta campi di stato. Evitare log di prompt, output dei sottoprocessi, variabili di ambiente, eccezioni contenenti path e dati Git. Gli eventi di audit e le ricevute restano nel profilo privato. Gli asset del prodotto sono incorporati e serviti dalla WebView. Il runtime T3 usa un processo e un namespace propri, separati dal trasporto della UI.

Vedi [migrazione dei dati](migration/RUST-MIGRATION.md), [matrice](migration/PARITY-MATRIX.md) e [limiti della piattaforma](PLATFORMS.md) per gli ambiti verificati.
