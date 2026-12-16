# Registro di migrazione

I codici MIG riguardano il porting. Le issue di prodotto rimangono nel tracker.

| Fase | Stato al 15 dicembre 2026 | Riscontro |
|---|---|---|
| MIG-00 | Completata | `31d35d7` su `204c451`, SHA remoto verificato. #31 separata. |
| MIG-01 | Completata | `f7af646`, baseline e matrice, 95 immagini di riferimento. |
| MIG-02 e 03 | Completate | Workspace in `df5ca34`, decisioni e strumenti in `8adcae1`. |
| MIG-04 e 05 | Verificate nel perimetro locale | Replay, contratti, WAL, backup e ripristino su copie. |
| MIG-06 e 07 | Parziali | Git e motore offline su Linux. Storico esterno e qualifica degli altri host ancora limitati. |
| MIG-08 | Parziale | T3 Code 0.1.16 reale con peer sintetico. Invio live bloccato. |
| MIG-09 e 10 | Parziali | Progetti, Pilot, Fixture, Workspace e Demo verificati in GTK. Altre WebView verificate all'avvio. |
| MIG-11 e 12 | Parità parziale, build native riuscite | Confronti offline, [quattro target](PLATFORM-MATRIX.md) con pacchetto e avvio. |
| MIG-13 | Parziale | In `5e305b2` ritirati landing e avvio web. Riferimenti necessari in `legacy/`. |
| MIG-14 | Eseguita nel perimetro disponibile | Review indipendenti per area con correzioni e test di regressione. |
| MIG-15 | Pubblicazione in bozza | Documenti, pubblicazione e [PR 32 in bozza](https://github.com/SteoXX/forgecrade/pull/32). |

## Cronologia

I pacchetti di sviluppo GTK e WebKitGTK mancano sull'host. Estratti da pacchetti Ubuntu in una directory temporanea insieme a Xvfb senza modifiche al sistema. Nextest, cargo-deny e cargo-llvm-cov provengono dai rispettivi archivi ufficiali con digest verificati. La CI originale verde include 78 esclusioni. Prossimo riscontro richiesto, confronto sulla stessa fixture indipendentemente dal trasporto.

## 02:10 CET · Collegamento dei componenti

- MIG-01 inventario salvato in `f7af646`. Sulla copia del commit di partenza, entrambe le migrazioni a v5, lint, formato e build riusciti. Test originali locali 5 + 12 + 11 + 324 senza esclusioni. Browser con CAPTURE, 68 verifiche originali e 18 passaggi di cattura supplementari superati, 20 saltati (4 live, 16 varianti mobili del peer). 95 immagini in spazio temporaneo privato. Vedi [design](DESIGN.md).
- MIG-02 e 03, prima base Cargo in `df5ca34`. Toolchain fissata, lock di processo e preferenze. Due test e Clippy verdi sul crate platform. Corretto conflitto GTK tra versioni del selettore file adottando la stessa versione di Dioxus Desktop con XDG Portal. Dipendenze desktop compilate su Linux in debug e release.
- MIG-04 a 12 in corso per aree disgiunte. L'interfaccia applicativa riceve un comando insieme a progetto e versione visualizzati. SQLite conferma la prenotazione prima di ogni controllo. La conferma dell'esito ha una ricevuta durable separata. Il desktop conserva le fixture in un archivio separato e non esegue inferenze.
- Prossimo riscontro, integrare e compilare insieme i crate e provare il ciclo Git → richiesta → chiarimento → verifica → riavvio. La precedente suite e le sue sorgenti restano fino alla verifica di parità.

## 02:29 CET · Procedura di recupero e UI nativa

- MIG-04–07. Dominio in `8dc3096` e `f45727a`. In Linux il confronto con la baseline comprende 79 prefissi, 40 stati di scheduling, 43 rifiuti, 368 ingressi del planner e 48 vettori di trasformazione. SQLite in `464d2b9`, Git in `daf4d88`, verifica e consegna su ref privata. La copia di un archivio v1 prodotto dal processo precedente è stata ripristinata con il codice Rust di `976bfba`. Eseguiti anche i test su migrazione ripetuta e arresto improvviso.
- Esecuzione isolata in `34335e6`, Invoice in `c81fcc5`, Testo in `c66970e`, Minutes in `b580b93`, Atlas Toy e oracolo Catalog in `fcf3614`. Linux ha superato timeout e cancellazione con Bubblewrap. Il confronto del runner coincide in quattro casi su cinque, con radice temporanea in sola lettura nel quinto. Verifiche native su sette casi Testo, sette Task e tre scenari Minutes con sandbox. Preview in `6498c66` con 12 confronti legacy riusciti, Coda ancora in corso.
- MIG-08. Due prove con il vero runtime T3 0.1.16 confinato e peer sintetico hanno coperto perdita di ricevuta e stop, senza inferenza. Il contratto di `29312d0` concorda con il bridge precedente in 12 prove. Il percorso live completo rimane da qualificare.
- MIG-09–12. Dioxus 0.7.10 usava un WebSocket interno. Selezionata la linea stabile 0.6.3 con protocollo nativo e apertura link delegata alla versione aggiornata della libreria, vedi `08f6efb`. Il primo avvio Xvfb ha individuato la directory condivisa con WebKitGTK. Separato lo stato privato in `7f37931`, che include anche la riassociazione esplicita dei registri legacy.
- MIG-14. Review indipendenti in corso. Trovati problemi sui percorsi Windows, confronto tra progetti e cartelle registrate, planner occupato durante il calcolo, archivio temporaneo e mutua esclusione T3. Prossimo riscontro, verificare il riavvio a prenotazione già scritta e l'avvio da pacchetto. Nessuna rimozione delle unità ancora prive di equivalenza, nessun merge.


## 02:54 CET · Primo pacchetto e integrazione multipiattaforma

- Su `8adcae1` tutti i controlli Cargo locali e il build release offline da archivio Git sono riusciti. Nextest ha eseguito 139 casi con 17 esclusioni. Le prove aggiuntive isolate includono runtime, Minutes, Pilot, confronto Preview e T3. Il vero bundle T3 con peer locale ha completato cinque turni M2 e Invoice senza rete. Nessun provider reale.
- Verificati in Xvfb il pacchetto Debian, il percorso Progetti fino alla ref privata esatta e i gate Atlas e Invoice. La versione GTK del selettore evita di dipendere da un portale desktop. Registrate misure di avvio e memoria. Test per la conferma nativa in `21b0f35`.
- In seguito alle review sono cambiati i lock di Coda e T3, la prenotazione del planner, l'archivio e l'osservazione delle copie, il controllo dei binding e la pubblicazione Invoice. Si vedano `74481e4`, `6171c2b`, `8e34167` e `f4c80bd`. Il primo run Linux della PR è verde. Clippy sugli altri sistemi ha rilevato codice Linux visibile sugli altri target, mutabilità solo Unix e decoding Windows. Corretti in `6aae4b0`. Clippy locale sul target MSVC superato, in attesa dei runner nativi.
- Il confronto sintetico Catalog in `a3aa43a` verifica due candidati, 1.024 pagine e 12 controlli per candidato. `5cb4bb3` isola i dati della WebView e abilita lo stato di prova esplicito, `c5388a3` legge il workspace senza effetto sul peer. Prossime azioni, controllare CI, provare le nuove superfici native e aggiornare le righe rimaste parziali.
## 03:25 CET · Build native e regressioni

- Windows MSVC e i due runner macOS hanno superato test, build release, packaging e apertura della finestra con verifica del registro su `afcd4c8`. Le correzioni riguardano fixture CRLF, alias di directory temporanee e lettura delle versioni Mach-O. Il run Linux precedente `c2277ca` era verde. Su `afcd4c8` il job del pacchetto si è fermato durante la pulizia dopo uno smoke riuscito. In `1c1d1f0` la pulizia aspetta la chiusura della cache WebKit con un limite, cinque ripetizioni locali riuscite.
- La suite Linux prima dell'integrazione Pilot ha superato Nextest con 160 prove e 22 esclusioni. Eseguiti a parte 21 casi opzionali, compresi ambiente grafico, confronto bidirezionale Preview e cinque test con T3 0.1.16 senza rete. L'altro processo è il figlio del test di crash. Una prova strumentata di copertura ha trovato i profili dei processi figli nel checkout temporaneo. In `cbfa2d5` rimangono nel filesystem temporaneo della sandbox. Ripetuti i cinque test T3 con copertura, senza modifiche al checkout.
- In `ab91ba6`, prima apertura concorrente sotto WAL corretta dopo una contesa riprodotta con lo strumento di copertura. In `2172576` riprodotta anche l'impossibilità di riaprire un planner annullato dopo esaurimento dei tentativi SQLite. Quattro nuove regressioni distinguono la risposta tardiva, la ricevuta esatta e il token discordante. Nessuna autorizzazione di lancio implicita.
- In `1612e83` la dashboard Pilot è disponibile tra le fixture. Prove positive di creazione, rifiuto duplicato, richiesta e conferma GTK. In `07b9ed3` chiusura differita e riapertura provate su Linux. `29bafe5` ripristina tempi e focus della Console, anche a 380 px di altezza. La [matrice](PARITY-MATRIX.md) elenca l'ambito raggiunto.
- Prossimo riscontro, estendere la verifica sul runtime T3 senza rete e rieseguire la qualifica integrata da una copia pulita. Il percorso live resta disabilitato. La bozza va aggiornata sullo SHA esatto pubblicato.
## 03:32 CET · Riscontri sul runtime esterno

- In `76787e9` il vero T3 Code 0.1.16 confinato ha conservato domanda e checkpoint su riavvio, deduplicato la chiave e accettato decisione e cancellazione su run distinte. Corretto il decoder del passaggio review aggiuntivo, che T3 restituisce come fallito dopo la cancellazione. Il file DSL è un input di test escluso dai pacchetti.
- In `83adcd4` la ricostruzione di una ricevuta mancante è riuscita anche sul binario T3 per un turno sintetico module. Il bundle esteso superava la dimensione massima. Ora vengono montati solo gli asset necessari. Il limite di spazio virtuale considera le riserve V8. La review ha trovato una dipendenza dalla versione dichiarata. In `526a91c` la prova e il comando dell'operatore verificano i digest sulla copia privata. Ripetuti entrambi i test overlay, con rifiuto esplicito del falso bundle.
- Controlli integrati locali di questa serie, 166 test superati e 24 esclusi da Nextest, 23 prove opzionali eseguite a parte e una prova figlia eseguita tramite il test padre. Con sandbox obbligatoria altre 28 esecuzioni Git, Testo e Coda riuscite. Le misure di copertura, il riepilogo delle review e i limiti sono nel [rapporto](FINAL-REPORT.md).
- Lo stato corrente ha 41 contratti verificati nel perimetro documentato, 9 parziali, 1 bloccato e 2 ritirati. La [PR 32](https://github.com/SteoXX/forgecrade/pull/32) riporta i controlli finali del commit pubblicato. Il primo lavoro di parità ancora aperto riguarda il confine dei profili T3 con il launcher esterno. Conservare il corpus per il confronto e seguire le [istruzioni di ripresa](RESUME-DEVELOPMENT.md).
## 03:38 CET · Lettura concorrente di Invoice

- Il run Linux di `3010672` è riuscito fino al pacchetto. Build locale offline da archivio Git, apertura dal pacchetto e cinque turni confinati riusciti. Confrontati anche [tre candidati Testo](PILOT-PARITY.md) su sei copie della base. Stessi alberi, 24/24 vettori per versione.
- In una ripetizione locale di Nextest sotto carico uno dei due scheduler Invoice ha restituito `Store(Busy)`. Due nuove prove con scrittore mantenuto attivo hanno riprodotto il problema sia alla riapertura del database aggiornato sia all'osservazione della prenotazione. Con `5b469a2` la lettura delle versioni usa una transazione coerente, la migrazione riacquisisce il writer solo se necessaria e la verifica di compatibilità del piano avviene anche sul percorso di sola lettura. L'assegnazione della prenotazione resta transazionale.
- Superati entrambi i test, 24 esecuzioni del confronto fra scheduler, 32 ripetizioni dei due test WAL, suite ordinaria e Nextest con 168 superati e 24 esclusi. Review indipendente della modifica conclusa senza ulteriori rilievi. Per gli esiti e i pacchetti della testa pubblicata verificare [PR 32](https://github.com/SteoXX/forgecrade/pull/32). La parità ancora aperta richiede di conservare la bozza.

## 03:58 CET · Controlli sui pacchetti scaricati e accessibilità

- Le tre pipeline su `e02db1c` hanno superato le prove native. Verificati i digest GitHub dei quattro archivi e i sei checksum interni. Su Linux ripetuti dal pacchetto registro, backup, storico, riapertura, Coda e diagnostica T3. Le 23 prove separate con copertura sono passate. Una precedente esecuzione parallela del runtime aveva esaurito lo spazio temporaneo durante le build pulite. Dopo aver spostato le build su disco sono passate le cinque prove anche in parallelo.
- Il confronto binario con gli header Mach-O ha invalidato l'artifact Apple Silicon. Il bundle aveva preso per minimo di sistema 1167.5, la versione del linker, anziché 11.0. Evitare le versioni arm64 precedenti a `bfa6cc3`. La correzione include regressioni sul parser e un controllo del minimo con il sistema di prova. Review indipendente e prove locali superate.
- In `04e684a` sostituiti i controlli di ripristino che WebKitGTK presentava ad AT-SPI senza ruolo. Verificati in GTK i nomi e gli stati dei pulsanti di archivio e SQLite, il mantenimento dei due valori immessi da tastiera, la navigazione fra viste e schede e la persistenza di tema chiaro e densità. Review indipendente conclusa. Resta la prova con lettori di schermo.
- Prossimo riscontro, ripetere sullo SHA della [PR 32](https://github.com/SteoXX/forgecrade/pull/32) la verifica degli eseguibili scaricati e del minimo macOS prima di indicare i pacchetti utilizzabili. Per la ripresa del port restano le righe parziali e il blocco T3 della [matrice](PARITY-MATRIX.md).
