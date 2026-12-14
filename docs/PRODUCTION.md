# Preparazione alla produzione · M13–M16

La versione di partenza è **1.0.0-rc.1** su Linux x64, per un solo host fidato. La Dashboard opera su loopback. Il motore gestisce richieste e operazioni circoscritte, worktree isolati, verifiche e consegna su ref privata del repository locale. Il benchmark iniziale ha completato tre casi con peer e uno dei tre casi reali. I risultati storici non cambiano con una nuova prova. La qualifica riguarda solo il profilo e la revisione misurati.

Ogni fase richiede evidenze separate per prove reali, simulazioni e misure assenti, controllo dei dati in uscita e revisione indipendente del commit esatto. Un blocco sicuro vale come prova di contenimento e resta una mancata consegna. L'avanzamento richiede una decisione esplicita. Nessuna fase autorizza la pubblicazione, il deploy, l'uso di progetti esistenti o la modifica della configurazione di servizi esterni.

| Fase | Prova richiesta | Criteri per valutare l'esito |
| --- | --- | --- |
| M13 · Affidabilità | Esercitare un turno reale concluso con risposta trattenuta localmente. Riavviare solo il servizio di prova, riconciliare dalla Dashboard e simulare quota e limite di frequenza separatamente. | Lo stesso turno è dimostrabile senza reinvio oppure la Dashboard lascia il lavoro sospeso. Una consegna richiede test, review e decisione sul medesimo SHA, una sola ref e nessuna modifica al checkout originale. Misurare tempi e numero di invii. |
| M14 · Scala, da avviare dopo M13 | Un repository sintetico grande, nuovo e senza remoti. Esercitare API e UI, un piano a dipendenze, più agenti nei limiti configurati, worktree distinti, controlli di build e test rappresentativi, un conflitto Git e un'interruzione controllata. Fissare prima del confronto dimensioni, carico e criteri. | Conservare i lavori in conflitto, evitare duplicati e lasciare intatto main. Confrontare con Codex solo in copie fresche della stessa base con gli stessi obiettivi, limiti, modello e ragionamento ove verificabili. Riportare consegne su tentativi, qualità sui test comuni, interventi, durata e soli consumi misurati. |
| M15 · Controlli operativi, da avviare dopo M14 | Provare isolamento, permessi minimi, separazione dei ruoli, protezioni di main su fixture, limiti di concorrenza e consumo osservabili, audit redatto, diagnosi e ripristino su copie separate. | Dimostrare blocchi e tracciabilità alle soglie, ripristino coerente e rifiuto delle prove incomplete. Esplicitare ciò che resta da qualificare nell'ambiente di destinazione. Ogni requisito aperto impedisce di dichiarare la disponibilità in produzione. |
| M16 · Solo backlog | Supporto nativo Linux, macOS e Windows, senza VM né WSL. | Richiede prove native per ciascun sistema e isolamento equivalente. Nessuna installazione prevista ora. Le opzioni sperimentali con motore Linux ospitato non condizionano M13–M15. |

## M13 · Procedura ripetibile

### Offline

Con Node 22, pnpm 11, Chrome, Git, Python 3 e Bubblewrap funzionanti in Linux x64, eseguire `pnpm check` da una copia pulita con dipendenze bloccate. Non impostare le variabili dei test live. Le verifiche includono

- Minutes con peer che completa un turno. La prima lettura conclusiva dell’implementer viene trattenuta prima della ricevuta. Con storia e modifiche verificabili il servizio ricostruisce la stessa risposta. Senza storia o con file invariati lascia sospeso il tentativo senza esporre una decisione.
- Dashboard Progetti Git su desktop e mobile. Un peer del planner simula separatamente limite di frequenza e quota esaurita. Ogni richiesta deve restare bloccata dopo il riavvio, con un invio e zero piani eseguibili. Il controllo dei worker paralleli copre anche il blocco delle nuove autorizzazioni e il replay del comando. Contano solo gli errori effettivamente osservati.

### Prova reale facoltativa e separata

Usare solo con autorizzazione per **un tentativo Minutes**, un implementer e un reviewer indipendente in sola lettura, entrambi su GPT-6 Luna low. Richiede il profilo ChatGPT esistente e i binari locali [T3 0.1.16 e Codex 0.177.1](LOCAL-T3.md) con helper. Nessuna chiave, nuovo login, spesa aggiuntiva o cambio di permessi. Fermarsi in caso di quota, errore di accesso, veto o prova insufficiente. Non riaprire tentativi precedenti.

Le richieste di versione e di guida di Codex, dirette o tramite il ponte T3, usano una directory temporanea dedicata per cartella di lavoro e HOME. I collegamenti degli strumenti creati dal binario durante questa verifica sono effimeri. La verifica di avvio continua a rifiutare i collegamenti nello stato persistente. Se una vecchia installazione resta bloccata, conservare le prove e verificare separatamente provenienza e titolarità dei residui a servizio fermo. Nessuna cancellazione automatica.

1. Preparare una nuova estrazione privata del commit verificato senza directory `.forgecrade`, con cache delle dipendenze già disponibile. Impostare solo i percorsi dei binari come nella guida T3. Non avviare un altro servizio.
2. Dalla radice della copia eseguire il blocco intero. Al primo errore la sequenza si interrompe.

```sh
(
  umask 077 &&
  node scripts/release-doctor.mjs --binaries &&
  pnpm install --offline --frozen-lockfile --ignore-scripts &&
  pnpm build &&
  node apps/local/dist/tests/minutes-canary.js --live-minutes
)
```

3. Il collaudo avvia la CLI `serve-t3` su loopback e usa Chrome per registrare Minutes e avviare i due ruoli. Il repository è nuovo, senza remoti e con una bozza locale. Un modulo caricato nel solo processo di prova trattiene la prima risposta conclusiva di `thread show` dell’implementer. Registra un'impronta SHA-256 di progetto, thread, esecuzione, SHA e risposta finale normalizzata. Non modifica il provider, il trasporto o la cronologia T3.
4. Prima e dopo il riavvio controlla **Da riconciliare**, intento presente, ricevuta e gate assenti e nessuna ref di consegna. **Riconcilia Minutes** rilegge la storia. Il test blocca e segnala come errore ogni reinvio. Solo dopo le verifiche può partire il primo e unico turno del reviewer. Verifica le impronte della risposta trattenuta, riletta e registrata, gli intervalli del ponte Codex, gli SHA e le evidenze del runner.
5. Se la review è positiva, esaminare localmente il diff in `.forgecrade/t3-plan/minutes/evidence.json` e verificare criteri e test. Solo se conformi, digitare lo SHA completo al prompt entro cinque minuti. L'harness preme **Approva consegna locale** sul gate verificato. Il servizio ripete i test sul commit, compreso il controllo dei 6000 ingressi, e pubblica solo `refs/forgecrade/private/minutes`. Dopo un secondo riavvio il test verifica di nuovo decisione, oggetti, unica voce del reflog, base e bozza.
6. Conservare stato e prove in area privata. Annotare commit del software, SHA sintetici, esito, tempi dei turni, tempo fino alla pausa, riavvio e riconciliazione fino alla fine della review osservati dal browser, durata della decisione esclusa l'attesa umana, invii, ref e anomalie. Un arresto richiede verifica dei dati locali prima di ogni conclusione. Non ripetere il ciclo per ottenere un esito favorevole.

Questo guasto riguarda l'ultimo passaggio locale tra lettura e coordinatore. Restano fuori dalla prova una perdita interna al provider, la disponibilità della sua cronologia in altri scenari, una quota reale, il ripristino generalizzato di qualunque DAG e i consumi non comunicati dal provider.
