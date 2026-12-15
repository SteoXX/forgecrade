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

## 02:29 CET · Procedura di recupero e UI nativa

- MIG-04–07. Dominio in `8dc3096` e `f45727a`. In Linux il confronto con la baseline comprende 79 prefissi, 40 stati di scheduling, 43 rifiuti, 368 ingressi del planner e 48 vettori di trasformazione. SQLite in `464d2b9`, Git in `daf4d88`, verifica e consegna su ref privata. La copia di un archivio v1 prodotto dal processo precedente è stata ripristinata con il codice Rust di `976bfba`. Eseguiti anche i test su migrazione ripetuta e arresto improvviso.
- Esecuzione isolata in `34335e6`, Invoice in `c81fcc5`, Testo in `c66970e`, Minutes in `b580b93`, Atlas Toy e oracolo Catalog in `fcf3614`. Linux ha superato timeout e cancellazione con Bubblewrap. Il confronto del runner coincide in quattro casi su cinque, con radice temporanea in sola lettura nel quinto. Verifiche native su sette casi Testo, sette Task e tre scenari Minutes con sandbox. Preview in `6498c66` con 12 confronti legacy riusciti, Coda ancora in corso.
- MIG-08. Due prove con il vero runtime T3 0.1.16 confinato e peer sintetico hanno coperto perdita di ricevuta e stop, senza inferenza. Il contratto di `29312d0` concorda con il bridge precedente in 12 prove. Il percorso live completo rimane da qualificare.
- MIG-09–12. Dioxus 0.7.10 usava un WebSocket interno. Selezionata la linea stabile 0.6.3 con protocollo nativo e apertura link delegata alla versione aggiornata della libreria, vedi `08f6efb`. Il primo avvio Xvfb ha individuato la directory condivisa con WebKitGTK. Separato lo stato privato in `7f37931`, che include anche la riassociazione esplicita dei registri legacy.
- MIG-14. Review indipendenti in corso. Trovati problemi sui percorsi Windows, confronto tra progetti e cartelle registrate, planner occupato durante il calcolo, archivio temporaneo e mutua esclusione T3. Prossimo riscontro, verificare il riavvio a prenotazione già scritta e l'avvio da pacchetto. Nessuna rimozione delle unità ancora prive di equivalenza, nessun merge.
