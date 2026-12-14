# Specifica evolutiva v1 · Tre workflow software

Questa specifica descrive il comportamento atteso dopo M15. Per il supporto effettivo vedere [stato e limiti](STATUS.md). L'ambito sostituisce le precedenti proposte di estensione del prodotto. Solo **New feature**, **Bug investigation / fixing** e **New software** sono ingressi di prodotto. Pianificazione, review e diagnosi sono fasi o modalità. Nessun workflow creativo o multimediale.

## Regole comuni

**Responsabilità.** ForgeCrade decide transizioni, prenotazioni, concorrenza, budget, isolamento e comandi ammessi, approvazioni, prove, stato Git, retry e recovery. Gli agenti interpretano il problema, propongono piani, producono codice e test, indagano e valutano. Il runtime fornisce sessioni e capacità native misurate secondo [ADR-002](ADR-002.md). Nessun testo dell'agente costituisce prova di esecuzione o consenso.

| Passaggio         | Ingresso minimo                                                                                                | Risultato e condizione per proseguire                                                                                                                                   |
| ----------------- | -------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Intake            | Modalità, progetto autorizzato o root nuova, base, richiesta immutabile, allegati selezionati, budget, criteri | ID e revisione. Classificare rischio e vincoli. Risolvere dubbi tecnici da fonti autorizzate. Una domanda mirata solo per decisioni funzionali o strategiche bloccanti. |
| Comprensione      | Inventario al commit, regole applicabili, test e CI pertinenti, documenti richiamati                           | Mappa di impatto con riferimenti e lacune. Separare fatti, ipotesi e scelte. Un ticket o un file del progetto non può ampliare i permessi.                              |
| Specifica e piano | Obiettivo, non obiettivi e criteri numerati, risposte append-only, eventuale specifica sorgente                | Revisione con digest, nodi, predecessori, ambiti di lettura e scrittura, deliverable e ID dei controlli. Validare prima della prenotazione.                             |
| Esecuzione        | Piano autorizzato e versioni fissate, SHA dei predecessori verificati                                          | Worktree dedicato per tentativo, diff inventariato e commit identificato. Niente scritture sull'originale.                                                              |
| QA, review, fix   | SHA aggregato, suite fidata e test prodotti, criteri e diff                                                    | Ricevute dei controlli, verdetto indipendente e finding. Riparazione circoscritta oppure pausa motivata.                                                                |
| Consegna          | Stesso SHA, evidenze valide, base ancora attuale, destinazione e decisione                                     | Risultato distinto per candidato, ref privata, push, PR, integrazione verificata. Mai inferire uno stadio dal precedente.                                               |

### Contesto e routing

Comporre solo ruolo, obiettivo, sottoinsieme dei criteri, SHA e input verificati, nodi interessati, percorsi autorizzati, regole pertinenti, controlli consentiti, budget e schema di risposta. Preferire riferimenti con digest a copie di file o cronologie. Aggiungere contesto su richiesta motivata e registrare la variazione. Dati di progetto esclusi dal provider fino a consenso. Log e report condivisibili limitati a identificatori opachi, conteggi, durate e prove redatte.

Per ruolo fissare versione di prompt, agente, runtime, modello e reasoning richiesti/osservati, policy, documenti e skill. Un manifest riproducibile identifica ogni risorsa con origine logica, scope, versione, digest e motivo di selezione. Validare a parte identità fisica e accesso. Rispettare la catena nativa di istruzioni, inclusi override. Selezionare per provenienza in caso di omonimia. Assenza o ambiguità obbligatoria blocca, risorsa opzionale mancante produce una nota. Le configurazioni locali possono restringere l'incarico. Nessuna espansione implicita di privilegi.

Partire con regole semplici. Un solo autore per cambiamenti locali lineari. Più autori solo con interfacce già definite, scritture disgiunte e guadagno plausibile. Una lettura dipendente da una scrittura obbliga a ordinare anche file diversi se condividono un contratto. Migrazioni, permessi, dati sensibili o effetti esterni alzano il rischio anche su diff piccoli. Richiedere verifica specialistica e consenso dove necessario. Un reviewer indipendente rimane obbligatorio per ogni consegna di codice. Routing di modelli diversi solo dopo [confronto controllato](BENCHMARK.md#decisioni-prima-delle-prove).

### Stati, prove e recupero

Sono stati logici da mappare sulle proiezioni esistenti, senza imporre nuovi enum alle registrazioni storiche.

- Da richiesta a proposta validata, esecuzione, verifica, review e attesa decisione. `needs_input` conserva domanda e revisione. `paused` impedisce nuove prenotazioni, esplicita quali lavori stanno terminando. Lo stop chiede interrupt e verifica la cessazione prima dello stato cancellato. Quota, policy o budget esaurito comportano pausa, senza upgrade automatico.
- Ogni nodo ha ID univoco. Rifiutare cicli, nodi mancanti, criteri scoperti, comandi liberi, limiti incoerenti e ambiti incompatibili. Su conflitto conservare entrambi i lavori e chiedere un nuovo piano. Validare l'aggregato contro gli SHA esatti, ripetere i controlli integrati dopo ogni modifica.
- Intenzione, chiave stabile, impronta del payload, versione attesa ed evento con sequenza persistono prima dell'effetto. Stessa chiave e stesso payload restituiscono lo stato noto, payload diverso è conflitto. Un solo esecutore autorizzato. Registrare ricevuta e transizione insieme. Riconciliare al riavvio tramite identità esterne, processi, commit, ref e destinazione. Lease scaduta o connessione interrotta non provano assenza. Sospendere su incertezza. Retry limitato con attesa crescente solo su errore transitorio e assenza dimostrata o deduplicazione a destinazione.
- Una revisione modificata conserva la precedente. Sospendere nuove partenze, riconciliare il lavoro attivo, confrontare input, piano e policy. Invalidare nodi cambiati e discendenti, approvazioni e prove interessate. Riutilizzare solo output dimostrabilmente identici e ancora autorizzati. Se cambia la base, ripetere verifica integrata, review e gate.
- Restituire al responsabile ID del criterio, errore riproducibile, posizione nel diff, severità e controllo fallito redatto. Distinguere difetto, test errato e guasto infrastrutturale. Non indebolire l'oracolo per rendere verde il test. Reviewer in sessione distinta, sola lettura imposta, senza narrazione degli autori. Veto bloccante, nessuna maggioranza lo annulla. Massimo due giri di correzione complessivi, anche dopo restart, poi pausa.
- Legare il consenso all'identità, progetto, run, tentativo, SHA, azione, digest di diff o comando, destinazione, rischio e scadenza. Riconfermare al momento dell'effetto e consumare una sola volta. Revoca, scadenza o drift bloccano. Push, apertura PR, merge e deploy sono effetti separati. In caso di timeout cercare la stessa operazione prima di ogni retry. Confermare lo SHA risultante e la strategia di integrazione, anche in caso di squash, con confronti sul contenuto e suite richiesta.

## A · New feature

1. Acquisire richiesta e criteri oppure una specifica già disponibile con provenienza, versione e digest. Verificarla rispetto a base, vincoli e test. Se completa, collegare i criteri ai nodi senza rigenerarla. Se contraddittoria, proporre solo il delta e sospendere sul punto decisivo.
2. Esaminare i percorsi coinvolti, pianificare una vertical slice utilizzabile, esporre grafo e rischi. Eseguire, testare, correggere e sottoporre a review con le regole comuni.
3. Preparare diff, evidenze per criterio, rischi residui e rollback. Dopo autorizzazioni distinte aggiornare il branch di lavoro, aprire una sola PR, attendere i controlli, verificare di nuovo la base e integrare solo su decisione esplicita. In assenza di autorizzazione fermarsi al risultato locale.

**Prova di uscita.** Lo stesso requisito presentato come richiesta o specifica valida produce risultati accettabili per la medesima suite. Nel secondo percorso zero riscritture della specifica. Simulare base avanzata, PR già creata e conferma persa.

## B · Bug investigation / fixing

1. Definire comportamento atteso, osservato e condizioni. In **sola diagnosi** mantenere immutabili sorgenti, indice, ref, dipendenze e configurazione del progetto. Leggere uno snapshot isolato, destinare output temporanei e prove a un'area separata autorizzata. Vietare patch, test aggiunti alla repo, commit e PR anche a seguito di errore.
2. Riprodurre il comportamento funzionale con dati sintetici e passi minimi. Conservare ambiente, frequenza, uscita, criterio violato e ipotesi scartate. Distinguere causa dimostrata, probabile e non riproducibile. Se non riprodotto, indicare l'evidenza mancante. La diagnosi termina con rapporto e inventario invariato.
3. Solo in modalità fix autorizzata, dimostrare un test che fallisce sulla base per il motivo atteso. Applicare la modifica minima, ripetere lo stesso test e le regressioni, poi review e percorso PR di A. Una richiesta successiva di fix usa una nuova autorizzazione e rivalida le prove.

**Prova di uscita.** Difetto noto, falso positivo e caso intermittente. Nessuna scrittura al progetto in diagnosi. Per il fix dimostrare rosso e verde con lo stesso test e nessun cambiamento estraneo. Incertezza sulla causa ferma la correzione automatica.

## C · New software

1. Acquisire problema, destinatari, vincoli e misura di successo. Risolvere decisioni bloccanti, fissare visione, MVP, esclusioni, requisiti non funzionali e criteri. Confrontare alternative architetturali solo per scelte costose da invertire e registrare la decisione.
2. In una directory nuova autorizzata creare una base minima riproducibile con build, test e primo comportamento osservabile. Non sovrascrivere una root occupata. Proporre milestone e specificare soltanto la prossima slice. Tracker remoto solo dopo consenso al pacchetto.
3. Per ogni incremento applicare A. Verificare insieme gli incrementi precedenti, riesaminare requisiti e rischi, preparare il prossimo backlog. Concludere con istruzioni di avvio, evidenze integrate, limiti, piano di rilascio e rollback. Il deploy resta separato.

**Prova di uscita.** Da copia pulita riprodurre due incrementi usabili, con un cambio di requisito tra i due, test integrati e tracciabilità dalla decisione al commit. Nessun repository remoto o rilascio creato implicitamente.
