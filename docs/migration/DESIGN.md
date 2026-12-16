# Riferimento visivo della migrazione desktop

Baseline `204c451cc65299db1721692c6fab1f063d06cfd9`. L'interfaccia operativa mantiene la lingua italiana, il marchio Forgecrade e i due temi. La landing promozionale è l'unica superficie visiva esclusa dal brief. Le demo sintetiche entrano nel desktop come superfici riconoscibili e separate dal registro operativo.

## Inventario delle superfici

| Vista legacy | Componenti e varianti | Comportamenti da conservare |
| --- | --- | --- |
| `/` · Landing | Identità, illustrazione della fabbrica, presentazione delle fasi, FAQ e collegamenti. | Rimuovere la superficie promozionale e il collegamento al sito. Conservare il marchio, gli asset pertinenti e le licenze. |
| `/app` · Console demo | Pipeline orizzontale a fasi, badge su nodi e stati, barra con ricerca e runtime, navigazione laterale comprimibile, coda, approvazioni, storico e filtro per repository. Dettaglio run con timeline, log, artifact a fisarmonica e pannello decisione. | Esplicitare l'origine sintetica di ogni stato e decisione. Conservare ricerca anche da tastiera, creazione di run simulate, filtri, densità, stato vuoto, disconnessione e ripresa. |
| `/workspace` · Archivio fixture M1 | Lista run, inspector con stato e tempi, richiesta di decisione, timeline e registro. | Conservare selezione alla rilettura, riconnessione, stato scaduto, errore con ultimo snapshot, distinzione tra archivio e motore attivo. |
| `/task` · Task Atlas | Intestazione con azione, cronologia a sinistra, inspector, diff, test, SHA e scelta a destra. | Conservare avvio, evidenze, decisione su revisione esatta, scadenza, feedback in attesa, esito di una decisione concorrente o con ricevuta persa. |
| `/beta` · Fixture Atlas e Invoice | Testata con stato, tema e densità. Lista con Attività/Inbox e inspector con Piano, Diff e test e Log. Dialog di integrazione. Variante del planner con Codex e azioni di annullamento e riconciliazione. | Mantenere stato del servizio, selezione, decisioni sulla ref e sullo SHA, esiti incerti e focus. Distinguere riconciliazione da avvio e assenza di prove da esito positivo. |
| `/beta#projects` · Progetti Git | Barra Progetti Git/Fixture, rail con form di registrazione e storico, configurazione di branch e verifica, intake su due colonne quando c'è spazio. | Conservare registrazione, validazione, scelta della base, priorità, budget, criteri, chiarimenti, consenso e storico. Sostituire il campo cartella limitato dal web con il selettore nativo entro i limiti delle policy. |
| `/beta#projects` · Profilo Testo | Percorsi assistito e manuale, proposta, dipendenze, preview, autorizzazione, decisione, timeline di tentativi e controlli, diff modale, esito con base, candidato e ref. | Conservare scelta del piano e digest, evidenza nello stesso contesto della decisione, dettagli e filtro dei tentativi, warning in riconnessione, approvazioni scadute e azione successiva esplicita. |
| `/beta#projects` · Pilot e ripristino | Il Pilot apre direttamente Progetti Git. Storico espandibile con impronta SHA-256, stato di verifica e report della copia ripristinata. | Conservare il consenso e la separazione tra stato attivo e storico ripristinato. Nessun riavvio implicito di sessioni o approvazioni. |
| `/beta` · Minutes | Sezione condizionale con brief, test consentito, stato, evidenza, diff espandibile, veto, decisione e verifica della consegna. | Mostrare dati e azioni consentiti dal runtime. A scadenza o invalidazione del gate preservare il diff e spostare il focus solo quando l'azione a fuoco perde validità. |
| M17 · Preview, DAG e QA | La baseline offre il flusso tramite CLI, con documentazione in `docs/M17-PREVIEW.md`. | Conservare la capacità di leggere preview, digest, stati ed evidenze anche se la superficie desktop cambia. La CLI comprendeva anche riconciliazione e stop. |

## Token, asset e componenti

I CSS di riferimento sono `src/base.css`, `console.css`, `workspace.css`, `task.css`, `beta.css` e `projects.css`. Le parti che dipendono da utility Tailwind richiedono equivalenti CSS locali quando il markup Rust usa le stesse classi.

| Token | Tema chiaro | Tema scuro |
| --- | --- | --- |
| Sfondo | `#f8f8f4` | `#101113` |
| Pannello | `#fff` | `#17181b` |
| Superficie attenuata | `#efefeb` | `#222327` |
| Testo / secondario | `#191a18` / `#60615b` | `#f4f4f3` / `#abaeb7` |
| Bordo / divisore | `#d9dad4` / `#c5c6bf` | `#303136` / `#46474d` |
| Accento / selezione | `#ff6722` / `#aa3801` | `#ff702f` / `#ff874d` |
| Positivo | `#19704e` | `#63dbaa` |
| Avviso | `#8c5200` | `#ffbe61` |
| Focus e informazione | `#245aa9` | `#82b5ff` |
| Errore | `#ba3434` | `#ff8c84` |
| Ombra | `0 6px 25px #15160a09` | Nessuna |

- Geist variabile in WOFF2 per titoli e testo, 13–14 px per il corpo operativo. Titolo Console 32 px e titoli Dashboard tra 26 e 50 px. IBM Plex Mono 500 per etichette da 11 px, valori, hash e log da 12 px. Newsreader corsivo serve la landing.
- `public/mark.svg` è il marchio arancione a strati. L'originale usa il simbolo da 32 px accanto al wordmark Geist. L'illustrazione della fabbrica è in `public/factory.webp` e `factory-small.webp`. Le licenze storiche sono in `public/licenses/`. La libreria Lucide usa icone lineari da 18 px con tratto 1,75 px. Conservare l'attribuzione Lucide per eventuali tracciati riutilizzati.
- La Console ha rail da 226 px, area principale larga al massimo 1512 px, margini da 24 a 54 px e pannelli da 12 px di raggio. Il layout operativo arriva a 1200 px in Fixture, a 1440 px in Progetti e a 1136 px nell'archivio. La rail Progetti varia tra 222 e 268 px. In Fixture il dettaglio resta accanto alla lista sopra 850 px e si impila sotto.
- Il pannello Fixture ha raggio da 14 px e separatori da 1 px. Spaziatura interna ordinaria 30 px, compatta 18 px. Le righe passano da 15 a 8 px di padding. I pulsanti condividono varianti pieno, accento, contorno e ghost. Altezza ordinaria 40 px, grande 48 px, piccola 32 px, quadrata 36 px.
- Dialog con sfondo del pannello, raggio da 12 px, bordo forte e oscuramento dello sfondo. Il dialog Invoice è largo al massimo 600 px e alto al massimo il 90% della finestra. Le decisioni evidenziano destinazione, revisione, rischio, scadenza e riscontri prima dell'azione.

## Accessibilità e aggiornamenti

- Conservare link salta al contenuto, nomi accessibili dei controlli solo icona e outline blu di 3 px con offset di 3 px. Il cambio di pagina porta il focus al contenuto visibile. Escape chiude i dialog e riporta il focus all'azione di origine quando ancora presente.
- Conservare i contrasti, il feedback testuale oltre al colore e le etichette di stato annunciate. Una selezione o una scheda attiva conserva il focus durante l'aggiornamento. Marcare i comandi pendenti e preservare diff, evidenza, selezione e scroll durante riconnessioni.
- La baseline riduce animazione, transizione e scorrimento animato con `prefers-reduced-motion`. I test tastiera, axe e larghezze strette della baseline sono riferimenti per la verifica desktop. Ridimensionamento e densità di pixel vanno verificati separatamente sulla WebView di sistema.

## Prove riproducibili

La baseline si verifica da una copia isolata del commit, con Node 22.22.1, pnpm 11.25.0, Chrome 159.0.8154.58 e Playwright Test 1.66.0. Le fixture caricano una scheda in memoria o un database temporaneo, con repository creati dalla suite e con il provider reale disattivato. Eseguire `pnpm migrate` due volte, poi `CAPTURE=1 pnpm check`. Le schermate di riferimento coprono larghezze di 1440 × 900 e 390 × 844 a DPR 1 con movimento ridotto nella seconda configurazione. Il test Fixture verifica anche una larghezza minima di 320 px. I risultati restano nell'archivio temporaneo delle prove, fuori dall'indice Git.

## Esito della baseline

La doppia migrazione della copia di prova ha restituito lo schema SQLite v5. Lint, formattazione, typecheck e build Vite sono riusciti. Il banco M0 ha completato 5 casi, i test dell'engine 12, il bridge Python 11 e la suite locale Node 324. La suite Node è durata 90,84 s. Playwright Test ha eseguito 68 casi originali e 18 passaggi supplementari con le stesse asserzioni e catture aggiuntive, per 86 passaggi in 4,7 minuti. Le 20 esclusioni sono 16 varianti mobile ridondanti dei peer Invoice e 4 casi live disattivati. Su questo host le prove con Bubblewrap sono state eseguite.

Le 95 catture all'avvio della migrazione comprendono le immagini di `CAPTURE=1`, i passaggi supplementari Playwright Test e una sessione Playwright CLI isolata. La sessione CLI copre anche Console a 1080 × 760 nei due temi, ricerca, creazione, approvazioni, storico, filtro per repository, log, artifact, pausa e run non disponibile. Sono stati esaminati anche stato di ripristino, richiesta con chiarimento, registro e stati di Minutes. I dati sono sintetici e le catture restano locali.

## Adattamenti desktop

- La finestra apre Progetti Git. Console demo, Invoice Toy, Atlas Toy, Archivio M1 e Minutes hanno voci proprie con indicazione esplicita del profilo sintetico. La promozione web rimane nella cronologia Git.
- Il selettore di cartella e file usa il dialog del sistema. Le conferme operative usano un dialog nativo e riportano i riferimenti verificati della modifica. La Console mantiene i dialog locali della demo, con focus iniziale, Escape e ritorno al controllo che li ha aperti.
- La finestra mantiene tema, densità e dimensioni logiche tra gli avvii. Il tema scuro resta la configurazione iniziale. I bordi dei campi hanno più contrasto rispetto ai divisori. I valori lunghi mostrano una didascalia e un'azione esplicita per la copia nativa.
- Forgecrade include il marchio, Geist e IBM Plex Mono nel binario Rust e li serve nel protocollo privato della WebView. Le licenze sono in `apps/desktop/assets/licenses/`. I colori, le superfici e la struttura a colonne seguono i token della baseline. Newsreader e le illustrazioni legacy appartengono alla landing.
- L'interfaccia usa [Dioxus Desktop 0.6.3](https://docs.rs/dioxus-desktop/0.6.3/dioxus_desktop/) per il protocollo interno della WebView. La linea 0.7 usa un listener TCP per gli aggiornamenti visivi. I comandi e gli snapshot applicativi restano chiamate Rust tipizzate.

## Controllo della finestra Linux

Le catture native WebKitGTK sotto Xvfb mostrano Progetti Git e Console con gli stessi colori, marchio e struttura del riferimento. La Console conserva il grafo con rami paralleli e la tabella delle run. Nella finestra stretta passa a due colonne di nodi e impila la navigazione. Invoice mantiene lista, inspector, prove e gate. I riferimenti in chiaro e scuro sono stati esaminati anche a 520 × 650 pixel.

La WebView ha reso la finestra Progetti a 1280 × 820 pixel con scala 1 e a 1040 × 920 pixel con scala GTK 2, corrispondenti a 520 × 460 pixel logici in quest'ultimo caso. Il cambio di tema ha prodotto i valori del fondo previsti. Ctrl+K apre la ricerca con il campo a fuoco ed Escape la chiude. Durante la prova il processo desktop non risultava in ascolto su TCP. Il controllo non qualifica Windows, macOS, lettori di schermo o l'intero insieme di interazioni e formati.

### Test nativo ripetibile

Su Linux, con WebKitGTK, GTK3, Git, `xvfb-run`, `xauth` e `xdotool` disponibili, eseguire dalla root del workspace.

```sh
cargo test --locked -p forgecrade-desktop --test native -- --ignored
```

La prova crea un display Xvfb dedicato con autorizzazione privata. I controlli di input sono vincolati al PID e alle dimensioni della finestra ForgeCrade. La prova registra e avvia Atlas Toy dalla WebView, verifica che l'apertura del dialog GTK non abbia già consumato il gate e conferma l'approvazione da tastiera. Conclusa l'operazione, termina il solo processo di prova e riapre il registro per verificare sei eventi e il riferimento alla decisione esatta. La sessione usa dati sintetici e non conserva schermate. Il test copre l'approvazione e la riapertura dello stato su Linux. La prova di chiusura mediante protocollo del window manager è descritta sotto.

## Controlli di integrazione successivi

La vista **Workspace** mostra lo stato vuoto prima di aprire la fixture M1. Alla successiva consultazione nella sessione GTK sono apparse le tre run. Selezionata la seconda, `Aggiorna` ha conservato dettaglio e selezione anche riducendo la finestra a 520 × 650. Le ore sono esplicite in UTC. Il percorso `Fixture → T3 Code` ha ricevuto il bundle dal selettore di directory GTK e ha confermato un turno M2 e quattro Invoice. Una seconda prova ha restituito l'annullamento dall'app.

Per il ripristino in Xvfb si è creato un profilo sintetico con storico Atlas e zero progetti. Il primo tentativo ha evidenziato la perdita delle graffe nel pattern dell'impronta SHA-256, interpretate come interpolazione RSX. Dopo la correzione in `d1c041c`, il digest letto indipendentemente dal file è stato accettato da tastiera. Il selettore GTK ha permesso di verificare la copia SQLite. Il secondo modulo ha creato l'archivio v2 e, usando il pulsante copia e Ctrl+V, ha prodotto un solo storico di ripristino, zero esiti irrisolti e nessuna sessione riattivata. Il test `both_restore_forms_render_inside_collapsed_button_disclosures` verifica il markup di entrambi i campi.
## Chiusura e ripresa della finestra

Prova GTK su display Xvfb riservato. La richiesta `WM_DELETE_WINDOW` a riposo ha concluso il processo con successo. Al riavvio è stata riletta la dimensione logica 874 × 580 da un profilo temporaneo con spazi e Unicode. Una seconda prova ha inviato la richiesta alla finestra principale durante il controllo di T3 Code 0.1.16 confinato. La finestra è rimasta mappata con il comando di annullamento disponibile. Dopo l'annullamento è scomparso l'avviso di attesa ed è rimasto l'esito finale. La successiva richiesta di chiusura è terminata con codice zero. L'avviso specifico è separato dagli eventuali errori di salvataggio in `07b9ed3`.

La [Console demo](DEMO-PARITY.md) usa un flusso di prova distinto. Per Pilot consultare la [verifica del profilo](PILOT-PARITY.md).

## Verifica AT-SPI in WebKitGTK

Su una sessione X11 e D-Bus privata si è abilitata l'interfaccia di accessibilità prima dell'avvio. Nella build `e02db1c` le due intestazioni HTML `summary` di ripristino esponevano lo stato aperto, ma il ruolo era sconosciuto. Il controllo condiviso ora usa un pulsante con un nome stabile, `aria-expanded` e `aria-controls`. Il pannello chiuso resta montato e nascosto. Il ripristino del profilo usa lo stesso controllo, con identificatori distinti per Pilot e Progetti.

Per ripetere la verifica, usare un profilo temporaneo vuoto e un client AT-SPI. In Progetti individuare **Verifica una copia SQLite** e **Archivio di storico e riscontri**. Su entrambi verificare ruolo pulsante, stato espandibile, passaggio da chiuso ad aperto e ritorno, focus e presenza dei controlli solo quando il pannello è aperto. Attivare vista compatta e tema chiaro. Attraversare le sei schede di Fixture, quindi Demo, Workspace e Progetti. Verificare che ogni pulsante e collegamento esposto abbia un nome, la vista selezionata risulti premuta e le preferenze siano ancora presenti alla successiva apertura.

La prova è riuscita sul binario release Linux con WebKitGTK. In entrambi i moduli il campo ha conservato 64 cifre esadecimali sintetiche immesse da tastiera dopo la chiusura e la riapertura del pannello. Verifica l'interfaccia AT-SPI di queste viste. Restano da qualificare annunci e ordine di lettura con lettori di schermo, modalità ad alto contrasto e altre WebView.
