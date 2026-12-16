---
name: factory-backend
description: Progetta e verifica il motore Rust della factory, le API in-process, Git e T3 Code, i journal SQLite, le approvazioni e il recupero.
---

# Motore della factory

Verifica [architettura](../../../docs/ARCHITECTURE.md), [ADR 003](../../../docs/ADR-003.md) e il profilo nella matrice. Se disponibile consulta la specifica privata v1.1, sezioni 2–4, 6–8 e 10, per i requisiti funzionali.

## Definisci i confini

- Mantieni il dominio indipendente da UI, SQLite e runtime. Distingui newtype di dominio, DTO e record persistiti. Usa enum esaustivi e Result con errori tipizzati. Valida byte e campi sconosciuti, varianti storiche, risposte CLI, digest e sequenze prima di proiettare i dati.
- Chiama le API Rust da Dioxus. Controlla in applicazione l'identità di progetto, la versione vista, la policy e la capacità del runner. Usa watch per invalidare uno snapshot, rileggi dal journal e rifiuta risposte tardive. Non demandare l'autorità al rendering.
- Separa il lavoro bloccante dal runtime asincrono. Passa argomenti distinti ai processi, limita ambiente, durata e output, propaga CancellationToken e attendi la terminazione dei figli. Mantieni i lock solo per la durata dell'operazione che proteggono. Distingui audit, eventi e tracing redatto.

## Mantieni un solo responsabile per run

Usa le interfacce pubbliche T3 verificate sulla release fissata, con permessi minimi. Verifica comandi e opzioni di `t3 thread` e `t3 workflow` tramite help, oppure scopri gli strumenti MCP autorizzati. Niente endpoint interni o accesso al DB T3. I workflow Labs richiedono attivazione esplicita.

Lascia a T3 sessioni, checkpoint e scheduling dei workflow che gestisce. Conserva localmente policy, evidenze, audit e proiezioni riconciliabili. Registra la corrispondenza tra progetto, run, task, tentativo, workflow, thread, worktree e SHA. Non aprire un secondo agente o scheduler per recuperare un run incerto. Un fallback richiede una lacuna dimostrata e un passaggio di responsabilità esplicito.

## Autorizza prima dell'effetto

Applica la policy nel runner o adapter. Per azioni sensibili come push, PR, merge, deploy o aumento dei privilegi, richiedi una decisione umana esplicita. Vincolala a identità, progetto, run, tentativo, SHA, azione, comando o hash del diff, destinazione, rischio e scadenza. Registra autore, orario e decisione. Una domanda ritirata o senza risposta non concede permessi.

Ricontrolla i vincoli al momento dell'esecuzione. Rifiuta decisioni scadute, revocate o con contesto diverso. Un intervento manuale che cambia il lavoro invalida le evidenze e le approvazioni interessate. Associa il consumo dell'approvazione a una sola operazione logica in transazione.

## Recupera senza duplicare task o scritture

1. **Prima dell'invio** assegna una chiave stabile all'operazione logica, conservata tra retry e riavvii. Per create e decisioni vincola la chiave all'ambito autorizzato e all'impronta del payload. Con vincolo univoco e transazione registra intenzione, versione dello stato ed evento con sequenza monotona per run. A parità di chiave e payload restituisci stato o risultato già registrato. Respingi il riuso con payload diverso.
2. **Durante l'esecuzione** assegna l'intenzione a un solo esecutore tramite aggiornamento condizionale. Se gestisci worker locali, usa lease e fencing token per respingere scritture tardive. Verifica la proprietà prima dell'effetto. Se disponibile, passa la chiave anche al destinatario. In T3 `workflow start --key` deduplica gli avvii del workflow. Gestisci a parte ogni effetto dei passi che T3 può ritentare.
3. **Alla conferma** salva ID esterno, risultato, transizione ed evento in una transazione locale. Un timeout tra effetto e conferma lascia l'esito incerto. Una transazione locale da sola non rende atomica una chiamata esterna.
4. **Al riavvio** riconcilia intenzioni aperte con snapshot T3, processi, thread, worktree, commit e destinazione effettiva. Riaggancia i task attivi, registra gli effetti già avvenuti e verifica le evidenze prima di dichiarare successo. Una lease scaduta non dimostra che il lavoro sia cessato.
5. **Se l'esito è incerto**, sospendi e chiedi riconciliazione. Ritenta solo se l'assenza dell'effetto è verificata o il destinatario garantisce deduplicazione per la stessa chiave, sempre con permessi validi. Limita tentativi e backoff agli errori transitori. Su errori di autenticazione, quota o policy metti in pausa.
6. **Per gli eventi** deduplica per origine e ID, salva proiezione e cursore insieme e recupera uno snapshot in caso di lacune. Il buffer MCP ha retention limitata. Verifica accesso e cursore prima di ripetere una proiezione dal journal locale.

## Prova gli invarianti

- Esercita il client Rust e i comandi con lo stesso confine del desktop. Verifica proiezione, eventi, rifiuti e conteggio degli effetti.
- Copri input malformato, accesso tra progetti, approvazione assente, scaduta o invalidata e stessa chiave con payload diverso. Per ogni rifiuto verifica zero effetti esterni.
- Con DB temporaneo reale e fake che conserva gli effetti tra riavvii, invia due richieste concorrenti equivalenti. Simula crash prima dell'invio, dopo l'effetto ma prima della conferma e dopo il commit locale. Ricrea l'istanza sullo stesso DB. Verifica un solo task, una sola scrittura effettiva e un solo evento per transizione, oppure pausa senza reinvio se l'esito resta ignoto.
- Prova anche replay duplicato, cursore perso, worker obsoleto e cancellazione durante un comando. Per Git usa un repository temporaneo. Mantieni i test nella repo e separa gli smoke test reali, che richiedono autorizzazione.
