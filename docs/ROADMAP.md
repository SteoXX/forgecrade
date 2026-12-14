# Roadmap di prodotto · M17–M24

Decisione del 14 dicembre 2026. [Base verificata M15](STATUS.md) · [Specifica dei tre workflow](WORKFLOWS.md) · [Decisione sul runtime](ADR-002.md) · [Orchestratore](ORCHESTRATOR.md)

ForgeCrade deve guadagnarsi l'uso quotidiano per classe di attività. La misura è software corretto con meno tempo, consumo e interventi rispetto a Codex diretto. Il pilot offline ha dimostrato controlli locali su un caso vincolato. Il primo rischio da eliminare è che ogni nuova richiesta richieda un nuovo motore.

## Ordine e regole di uscita

- **[M16 rimane in backlog](PRODUCTION.md).** Portare isolamento, runner e recovery su Linux, macOS e Windows nativi richiede host e prove dedicate per ciascun sistema, senza VM o WSL. Riaprire solo a fronte di una priorità di prodotto. Confrontare sulla stessa fixture compatibilità, tempi e decisioni dopo riavvio. Niente qualifica per analogia, sospendere qualunque piattaforma senza parità dei controlli. Non blocca il percorso Linux x64.
- M17 anticipa di M18 soltanto il contesto identificabile per ruolo e di M19 soltanto piano validato, budget, checkpoint degli effetti e review. Anticipa anche la misura di M23. Così un difetto nella consegna emerge prima di progettare registri o nuovi scheduler.
- M18 e M19 si verificano sul flusso feature già usabile. Se un'astrazione non migliora un caso concreto, chiudere la decisione con le prove e proporre di ridurre lo scope. M20–M22 riusano lo stesso percorso di consegna. M23 decide dove conviene usarlo. M24 delimita gli ambienti qualificati.
- **Definition of Done comune.** Demo ripetibile dalla base fissata, criteri provati sullo SHA consegnato, suite di regressione e CI verdi, verifica negativa di policy e recovery pertinente, review indipendente, limiti e procedura di ripresa documentati, [misure](BENCHMARK.md) comprensive degli insuccessi. Segnalare ogni skip. Un gate obbligatorio ignoto, un effetto ambiguo o una regressione bloccante ferma la promozione. Separare sempre simulazione, fixture offline, runtime con peer e provider reale.
- **Passaggio di milestone.** Applicare la [revisione di fine milestone](ORCHESTRATOR.md#fine-milestone) prima di avanzare. GitHub è la fonte per stato, blocchi e assegnazioni. Nessun backlog anticipato per M19–M24. La sola attività M18 già definita è [#26](https://github.com/SteoXX/forgecrade/issues/26). Rivederla alla fine di M17.

## [M17 · Feature multi-modulo e confronto con Codex](https://github.com/SteoXX/forgecrade/milestone/1)

Superare il vocabolario Testo e consegnare una feature CLI multi-modulo su Linux x64. Due richieste diverse sulla stessa base sintetica, piano validato, worktree isolati, QA, review, recovery, ref privata e confronto con Codex. Esclusi repository reali e migrazione runtime.

**Prerequisiti.** M15 integrata. A e B indipendenti, poi C, D, E e F. M16 non blocca.

**Decisione e prova.** Congelare solo i contratti necessari a Q1/Q2 e i limiti del [piano M17](M17-PLAN.md). I contatori e la riconciliazione partono al primo effetto. Il confronto live resta HITL.

**Uscita.** Stesso motore senza eccezioni per caso, 3/3 consegne offline per richiesta e tutti i guasti contenuti. T3 con peer qualificato separatamente. Per chiusura qualificata, consenso live distinto, tre blocchi comparabili tra i tre percorsi e 3/3 consegne ForgeCrade su Q1. Fermarsi su lacune o dati incompleti.

## [M18 · Contesto riproducibile, agenti e skill](https://github.com/SteoXX/forgecrade/milestone/2)

Rendere spiegabile e ripetibile il contesto assegnato a ciascun ruolo in worktree diversi. Regole per directory, policy, documenti, skill locali e globali, profili versionati e selezione minima. Riutilizzare la discovery nativa. Esclusi marketplace, indicizzazione universale e installazioni implicite.

**Prerequisiti.** Gate motore M17 (#23) per il lavoro offline. Per qualificare il runtime occorre evidenza sul relativo percorso M17.

**Decisione e prova.** Partire dal manifest e da una prova di divergenza. Introdurre profili distinti solo se autore e reviewer richiedono selezioni diverse. Verificare regole annidate, omonimi, esclusioni, origine, hash e assenza di contenuti privati. Misurare byte selezionati, tempi e token solo se osservabili.

**Uscita.** Due worktree puliti con stessi input producono lo stesso manifest logico. Un cambio di policy o skill invalida il riuso. Dipendenze obbligatorie assenti o ambigue bloccano prima dell’invio. Q1 e Q2 restano verdi e il report confronta volume di contesto ed esiti.

## [M19 · Workflow modificabili e ripresa](https://github.com/SteoXX/forgecrade/milestone/3)

Riprendere un lavoro sospeso su una nuova revisione senza ripetere effetti né usare prove obsolete. Estendere il coordinatore esistente con checkpoint, domanda, revisione, routing per rischio, dipendenze, budget e approvazioni. Esclusi DSL, scheduler concorrenti e worker distribuiti.

**Prerequisiti.** Motore M17 e identità del contesto M18. Richiesto un secondo percorso concreto che debba sospendersi e cambiare piano.

**Decisione e prova.** Confrontare Q1 con un caso che richiede chiarimento a metà. Iniettare crash ai confini intento/effetto/ricevuta, risposta duplicata, lease obsoleta e conflitto. Misurare lavoro ripetuto e tempo di ripresa. Se il percorso corrente basta, documentare la prova e saltare le astrazioni.

**Uscita.** Dopo un riavvio una risposta modifica il piano e invalida solo nodi dipendenti, prove e decisioni interessate. Nessun doppio invio o sforamento. Un esito ignoto resta sospeso. Dimostrare esecuzione seriale e parallela corretta.

## [M20 · New feature su repository esistente](https://github.com/SteoXX/forgecrade/milestone/4)

Passare da una richiesta o specifica già disponibile a un’integrazione verificabile. Comprensione mirata del repository, chiarimenti, riuso della specifica, piano, implementazione, test, review, fix limitati e integrazione GitHub autorizzata. Esclusi merge automatici e deploy.

**Prerequisiti.** M17–M19 con runtime qualificato per l’ambiente usato. Consenso distinto per software esistente e per ogni effetto remoto.

**Decisione e prova.** Distinguere proposta locale, PR e integrazione. Provare conflitto, specifica obsoleta e risposta remota persa con fake e Git temporaneo. Confrontare tempi, chiarimenti e accettazione a parità di brief. Senza consenso remoto indicare esplicitamente il limite della prova.

**Uscita.** Due ingressi completano il percorso. Una specifica valida conserva identità e criteri senza rigenerazione. Cambio base invalida il gate. Su fixture nessun duplicato dopo timeout. La qualifica GitHub richiede prova autorizzata di una sola PR e verifica dello SHA integrato.

## [M21 · Diagnosi e correzione di bug](https://github.com/SteoXX/forgecrade/milestone/5)

Distinguere un difetto dimostrato da un’ipotesi e consentire la sola diagnosi senza modifiche. Riproduzione funzionale, evidenze, causa, test rosso, modifica minima, test verde, review e PR autorizzata. Nessun passaggio implicito dalla diagnosi alla scrittura.

**Prerequisiti.** Controlli e consegna di M20, criteri di riproduzione e perimetro esplicito.

**Decisione e prova.** Provare difetto noto, errore intermittente e falso positivo. Confrontare precisione della diagnosi, tempo alla riproduzione, regressioni e costo per fix accettato. Fermare il fix se la causa non è supportata dalle evidenze.

**Uscita.** Diagnosi con zero mutazioni al repository e nessuna PR anche su errore. Caso non riproducibile dichiarato inconcludente. Per un bug noto prova rosso sulla base, verde sul fix, suite integrata e review sullo stesso SHA. PR reale solo se autorizzata.

## [M22 · New software incrementale](https://github.com/SteoXX/forgecrade/milestone/6)

Tradurre un’idea in un MVP verificabile mantenendo tracciabilità tra decisioni e incrementi. Visione, requisiti, non obiettivi, architettura, foundation, milestone, specifiche e issue progressive, sviluppo e preparazione al rilascio. Nessun deploy o creazione remota automatica.

**Prerequisiti.** Consegna M20, regressioni M21 e decisioni sul perimetro del prodotto.

**Decisione e prova.** Esercitare una modifica ai requisiti fra gli incrementi. Confrontare tempo al primo risultato utile, rilavorazioni e costo complessivo del secondo incremento. Sospendere su requisito decisivo irrisolto o riproducibilità mancante.

**Uscita.** Da una directory vuota autorizzata ottenere una base riproducibile, due incrementi usabili, criteri tracciati a test e revisioni, verifica integrata da copia pulita e checklist di rilascio con rollback.

## [M23 · Efficienza AI comparata](https://github.com/SteoXX/forgecrade/milestone/7)

Stabilire dove ForgeCrade migliora davvero la consegna rispetto a Codex usato direttamente. Tre percorsi comparabili, telemetria di consumi e interventi, esperimenti isolati su contesto, modello e routing. Esclusi upgrade automatici e stime trattate come costi reali.

**Prerequisiti.** Misure da M17, casi rappresentativi M20–M22, autorizzazioni e protocollo preregistrato.

**Decisione e prova.** Applicare il [protocollo](BENCHMARK.md) prima di variare un fattore. Confrontare con entrambi i nativi. Un risultato negativo valido conclude l'esperimento e impedisce di dichiarare superiorità.

**Uscita.** Report per workflow con fallimenti, copertura e incertezza. Nessuna regressione critica. Per promuovere complessità richiedere qualità entro 5 punti, beneficio primario almeno 15% e peggioramento escluso oltre 10% altrove. Se inconcludente conservare il percorso semplice e documentare la decisione.

## [M24 · Qualifica operativa dei tre workflow](https://github.com/SteoXX/forgecrade/milestone/8)

Definire quali ambienti e profili si possono usare con affidabilità per lavoro quotidiano. Matrice per workflow, runtime e ambiente, permessi, isolamento, audit, carico, interruzioni, backup, ripristino e rollback. Esclusi ambienti non provati, deploy e promesse multipiattaforma.

**Prerequisiti.** M20–M22 verificati, decisione M23, vincoli e soglie concordati per ciascun ambiente. M16 solo per eventuali piattaforme native aggiuntive.

**Decisione e prova.** Ripetere da installazione pulita sull'ambiente target anche prove di perdita dello stato e ripristino su host nuovo. Misurare tempi di recupero, perdita dati, affidabilità e costo per accettato rispetto ai limiti preregistrati. Separare idoneità operativa e vantaggio economico.

**Uscita.** Su ogni profilo dichiarato verificare i tre flussi con provider autorizzato, zero difetti bloccanti, zero effetti duplicati, recovery e rollback riusciti, limiti misurati rispettati e review indipendente. Evidenza incompleta implica no-go per quel profilo.
