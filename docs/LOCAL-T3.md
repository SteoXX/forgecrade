# Invoice Toy dalla Dashboard con T3 e Codex

Usa il checkout principale su HADES-Ubuntu e segui i prerequisiti di [avvio locale](../README.md#avvio-locale). Servono inoltre Python 3, iproute2, util-linux, Bubblewrap, i namespace utente e di rete Linux e un browser Chrome o Chromium già installato. Il percorso usa T3 Code 0.1.16, il binario nativo Codex 0.177.1 con il suo helper `codex-code-mode-host` e la sessione ChatGPT già autenticata.

## Primo avvio

Recupera l'archivio ufficiale indicato in [M0](M0.md#riproduzione) e verifica il digest prima dell'estrazione. Su HADES, dalla radice del progetto, con l'archivio a disposizione, esegui

```sh
pnpm install --frozen-lockfile
pnpm migrate
mkdir -p .forgecrade/runtime
printf '%s  %s\n' f1ba7ef3a640126cfdffd328e2ddbc3d634aa251189889f10b2242a481d413ca \
  /percorso/t3-0.1.16-linux-x64.tar.gz | sha256sum --check &&
tar -xzf /percorso/t3-0.1.16-linux-x64.tar.gz -C .forgecrade/runtime
```

Per ogni avvio T3 esegui

```sh
export FORGECRADE_T3_BINARY="$PWD/.forgecrade/runtime/t3-0.1.16-linux-x64/t3"
codex_package=$(dirname "$(dirname "$(readlink -f "$(command -v codex)")")")
export FORGECRADE_CODEX_BINARY="$codex_package/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex"
pnpm run local:t3
```

`FORGECRADE_CODEX_BINARY` indica il binario nativo, con l'helper nella stessa directory. Se Codex usa un percorso autenticato diverso da `~/.codex/auth.json`, indica quel file con `FORGECRADE_CODEX_AUTH`. Il launcher richiede l'autenticazione ChatGPT preesistente. Lo stato T3 della fixture è in `.forgecrade/t3-plan/`, con un SQLite separato. La Dashboard usa il loopback dell’host sulla porta 4317. La porta 38241 appartiene al loopback del namespace privato di T3. Per riprendere da quella directory riusa gli stessi comandi. Con una build pronta è sufficiente `node apps/local/dist/cli.js serve-t3` con le stesse variabili.

Apri la [landing locale](http://127.0.0.1:4317/), seleziona **Beta locale** e **Avvia piano con Codex**. La sezione **Diff e test** mostra gli SHA e le evidenze dei turni. **Esamina richiesta** mostra lo SHA candidato con la destinazione `refs/forgecrade/private/invoice`. **Approva integrazione** crea il riferimento nel solo repository sintetico. La Dashboard mostra lo SHA integrato dopo il controllo Git.

## Esecuzione e recupero

Avvio, annullamento e riconciliazione usano comandi distinti, legati a progetto, run e chiave di idempotenza. Lo stesso comando restituisce lo stato registrato. Cambiare il payload riutilizzando la chiave produce un conflitto. ForgeCrade prenota i task in SQLite, inclusa la revisione indipendente. Ogni prenotazione consuma il budget prima dell’invio e richiede una lease valida. Il percorso nominale richiede quattro turni. T3 crea i thread e i worktree sullo SHA passato dalla prenotazione. I turni GPT-6 Luna low leggono i file della fixture e restituiscono i risultati. ForgeCrade registra i commit dei produttori dopo la verifica della risposta e controlla i file e i valori del candidato finale. Un thread separato esamina il candidato in un proprio worktree in sola lettura. Il gate registra lo SHA già testato e revisionato. Al consumo della decisione ForgeCrade ricontrolla le revisioni e usa una transazione Git che verifica la base, HEAD del candidato e i rami dei thread prima di creare la ref privata.

Il server T3 e la CLI girano insieme in Bubblewrap con rete privata e solo loopback. Il bundle T3 è montato in sola lettura. Le scritture persistenti sono limitate al repository sintetico e alle directory dedicate di T3. Il server registra la fixture con `--auto-bootstrap-project-from-cwd`. Un errore di lettura non attiva `project add`. Il planner invoca la CLI attraverso un socket Unix privato. Un secondo socket collega lo standard input e lo standard output del ponte Codex senza esporre a T3 il file di autenticazione.

Il processo Codex usa una radice separata e worktree montati in sola lettura. Il suo profilo limita le chiamate dei tool a letture senza rete o approvazioni e maschera il file di autenticazione. Il launcher verifica questi limiti all'avvio del processo. Il proxy del processo accetta tunnel TLS per `chatgpt.com:443` e `auth.openai.com:443`. L'autenticazione è montata in sola lettura e l'applicazione inoltra al modello solo il brief sintetico e il checkout della fixture.

Se la preparazione si interrompe, **Riconcilia piano** completa i worktree mancanti solo in assenza di intento e ricevuta. I nuovi rami usano `factory/<run-id>/<task-id>`. Il preflight registra ramo e SHA. Quando il socket è pronto, il planner verifica la lease prima e dopo la scrittura durevole dell’intento. Il processo privato verifica la scadenza prima di avviare la CLI. Il ponte controlla ramo e HEAD prima di inoltrare la richiesta a Codex. Dopo la registrazione dell’intento la riconciliazione è di sola osservazione. Se il server T3 termina, la richiesta successiva ricrea il trasporto privato. Se mancano elementi sufficienti la Dashboard mostra **Da riconciliare**.

Per interrompere un piano attivo usa **Annulla piano** nella Dashboard T3. La CLI pubblica T3 0.1.16 non espone l’interruzione del turno. Il ponte chiede `turn/interrupt` a Codex per ciascun turno attivo del run. ForgeCrade registra l’annullamento solo quando T3 conferma la conclusione. Se l’esito resta incerto, usa **Riconcilia piano** per ricontrollare. Il comando `plan-control` continua a operare sul solo database sintetico.

Le ricevute vengono scritte in un file temporaneo, sincronizzate e pubblicate con una rinomina atomica. Se una vecchia ricevuta è vuota o contiene solo l’inizio del JSON, ForgeCrade consulta il turno già registrato. La ripara soltanto se l’intento coincide, T3 conferma il risultato e i byte presenti corrispondono all’inizio della ricevuta ricostruita. In caso di discordanza conserva il file e sospende il piano.

La decisione salva anche l’impronta delle versioni dei file e delle directory. L’impronta `v2` include l’indice Git effettivo del repository e di ogni worktree, anche quando si trova fuori dal checkout. Una modifica dell’indice o la sostituzione di una directory con un file invalida l’approvazione. Le decisioni già concluse mantengono il loro esito. Se un’approvazione precedente è ancora in attesa di conferma e manca l’impronta dell’indice, il recupero lascia la pubblicazione in verifica senza eliminare la ref. Git registra l’ID del gate nel reflog della ref privata. Se manca la risposta del publisher, il recupero confronta SHA, reflog, impronta e oggetti Git prima di confermare. Se rileva una mutazione rimuove la ref con un confronto sullo SHA atteso. In assenza di prove sufficienti la decisione resta in attesa di verifica. Il recupero non ripete la pubblicazione. Tra il commit Git e la verifica conclusiva la ref può essere visibile temporaneamente, anche fino al riavvio in caso di arresto.

Un nuovo collaudo richiede uno stato iniziale vuoto. Per conservare le evidenze precedenti, chiudi il servizio e archivia la sua directory di stato in un percorso locale privato prima di ripartire.

## Verifiche

`pnpm check` usa il peer controllato per le prove di resilienza e continua a coprire i flussi sintetici. Per il collaudo reale, usa la Dashboard T3 con stato nuovo già in ascolto e lancia

```sh
FORGECRADE_T3_LIVE=1 pnpm exec playwright test tests/t3-live.spec.ts --project=desktop --output .forgecrade/evidence/codex-live
```

Per provare il riavvio del solo server T3 con una fixture temporanea e autenticazione sintetica, dopo la compilazione e con le variabili dei binari impostate, esegui `node apps/local/dist/tests/t3-transport.js`. La prova non avvia turni.

Il test Playwright reale esegue avvio e approvazione nel browser e conserva screenshot locali dei turni, del gate e dello SHA integrato.

## Collaudo del 13 dicembre 2026

Checkout di partenza `5c360d989e4c25f80486c9890a0de2c3c686b91e`. HADES-Ubuntu, Chrome 158.0.8127.36, Node.js 22.22.1, pnpm 11.25.0 e SQLite schema v4. L'installazione da lockfile, la doppia migrazione e l'avvio da landing sono stati verificati nel checkout principale.

La prova nominale con T3 0.1.16 e Codex reale è partita dalla landing e si è conclusa con l'approvazione nella stessa sessione Chrome. Il repository sintetico aveva zero remoti. I quattro turni hanno usato GPT-6 Luna low, profilo in sola lettura e approvazioni disabilitate. In questa prova storica il tempo iniziale precedeva l’inoltro di `turn/start`. La prova del 14 dicembre usa la conferma del provider. Gli ID di thread, run e worktree sono abbreviati.

| Task | Thread | Turno | Worktree | Intervallo dal piano | SHA in ingresso | SHA prodotto |
| --- | --- | --- | --- | --- | --- | --- |
| net | `…1c11623f` | `…1c11623f:ordinal:1` | `…71f6486a` | 3.807–6.357 ms | `bf78f7b526ae81e341f5ca06cf331e1a44c530d2` | `ba8933419c59c06f32e92c423283ea1bc7ca37ad` |
| tax | `…562e0723` | `…562e0723:ordinal:1` | `…ede47ab9` | 3.809–6.305 ms | `bf78f7b526ae81e341f5ca06cf331e1a44c530d2` | `1854ffdd11f9e7d8e417397be56f6c6619870a69` |
| total | `…658ac418` | `…658ac418:ordinal:1` | `…e0710b54` | 8.161–10.544 ms | `d7932d2d2763cc5b2334671f256208e51b25c11e` | `a188c6ddff71b34e87708aaaddb22c5b2e4f18d9` |
| Review | `…8cf29e6a` | `…8cf29e6a:ordinal:1` | `…a28ac23d` | 12.695–20.841 ms | `a188c6ddff71b34e87708aaaddb22c5b2e4f18d9` | Favorevole |

Gli intervalli misurati a partire dalla richiesta si sovrapponevano per 2.496 ms. Il commit di partenza di `total` ha come genitori i due commit in tabella. I test aritmetici del candidato sono passati. Lo SHA del candidato `a188c6ddff71b34e87708aaaddb22c5b2e4f18d9` coincide con quello revisionato, mostrato nel gate, approvato e pubblicato nella ref privata. Le catture locali mostrano i turni, il gate e l'esito. La vista delle evidenze è stata controllata anche a 390 px.

Le tre prove Playwright separate con il peer controllato hanno verificato il recupero da ricevuta persa dopo il completamento, la pausa con esito non ricostruibile e il rifiuto di una mutazione dopo la registrazione dell'approvazione. Nel primo caso il riavvio ha conservato quattro invii unici e cinque commit raggiungibili, inclusi seed e unione dei produttori. Nel secondo sono rimasti due invii e la UI ha mostrato **Da riconciliare**. Nel terzo la UI ha mostrato **Integrazione invalidata** e la ref privata era assente. La perdita di ricevuta e il riavvio sono stati collaudati con il peer controllato.

## Verifica delle correzioni del 14 dicembre 2026

Su HADES-Ubuntu, Chrome ha completato il percorso dalla landing all’approvazione in una sessione, senza riavvii. T3 0.1.16 e Codex 0.177.1 hanno eseguito quattro turni al primo invio, tutti con suffisso `:ordinal:1`. I tempi sono misurati in millisecondi dall’avvio del piano, tra le notifiche `turn/started` e `turn/completed` dello stesso thread e turno.

| Task | Thread | Inizio | Fine | SHA prodotto o revisionato |
| --- | --- | ---: | ---: | --- |
| net | `…a52f853e` | 3372 | 5544 | `4ba27f349920f890459646c164d2493dae1371eb` |
| tax | `…8a8fe7a6` | 3373 | 5746 | `47e38faef676c6e728ba44d71b8536fe6df89072` |
| total | `…4c64624a` | 7549 | 12310 | `75a2eb5eb2af9fcdda5a07f47c641cee959a7576` |
| Review | `…c55c989b` | 13756 | 21495 | `75a2eb5eb2af9fcdda5a07f47c641cee959a7576` |

La sovrapposizione confermata è di 2.171 ms. Il commit di ingresso di `total`, `31df0ba88d7b823dae019473eaca57158b02bc4a`, ha per genitori i risultati di net e tax. Il candidato ha superato i test e la revisione. Lo SHA del gate coincide con quello della ref privata. La fixture aveva zero remoti.

Le prove controllate coprono anche il recupero da una risposta iniziale incompatibile, il focus da tastiera a 390 e 1440 px e una modifica dopo l’ultimo controllo del candidato. Durante la pubblicazione, ForgeCrade confronta le versioni di file e directory dopo `prepare`, con le ref bloccate. Se rileva una modifica, interrompe la transazione. Git non blocca le scritture esterne ai file durante `commit`. Per questa finestra il controllo successivo rimuove la ref solo se punta ancora allo SHA appena pubblicato.

## Seconda verifica della review del 14 dicembre 2026

Chrome su HADES-Ubuntu ha completato il flusso reale dalla landing alla ref privata in una sessione. Quattro turni al primo invio, 1.969 ms di sovrapposizione confermata e zero remoti. I risultati di net e tax, `92b26b46d438774a2b4accd77ccfeaf8fe5d992c` e `b5a2f867bf821f230449b68f6a5111b199ddc0a1`, sono i genitori di `ec89c92c8ff737f3818a720c468e3eb7d9f0839f`, base di total. Il candidato testato, revisionato, approvato e pubblicato era `88fde3120a226eb9fa2e45bddb8e0b062966ca0c`.

In una seconda fixture reale, dopo la conferma di avvio di entrambi i turni, **Annulla piano** ha portato la Dashboard a **Piano annullato**. Entrambi i rami sono rimasti allo SHA iniziale. La ref privata era assente.

Con peer controllato, Playwright ha verificato la scadenza durante l’attesa di autorizzazione, la ripresa dopo preparazione parziale e due arresti forzati dopo il commit Git. Alla ripartenza la pubblicazione intatta è stata riconosciuta senza ripeterla. La modifica di `total.txt` prima dell’arresto ha invece causato l’invalidazione e la rimozione della ref.

## Terza verifica della review

I casi Playwright `empty` e `truncated` simulano le ricevute parziali lasciate da una versione precedente dopo l’arresto del processo. Il peer controllato permette di verificare che al riavvio il piano completi i quattro invii con un solo commit per task. I casi `index` e `postindex` cambiano il solo bit eseguibile nell’indice del candidato, rispettivamente dopo l’ultima verifica e tra arresto e riavvio. Il caso `replace` conserva il worktree originale e lo sostituisce con un file prima del riavvio. In tutti e tre i casi di mutazione la Dashboard deve mostrare l’invalidazione e la ref privata deve risultare assente.

Il nuovo collaudo nominale in Chrome con T3 e Codex reale ha completato quattro turni al primo invio. La sovrapposizione confermata dei produttori è stata di 2.321 ms. Lo SHA testato, revisionato, approvato e pubblicato nella ref privata era `aa378aa77bd399cd4f566feb9778019df30ce61c`. Le prove di guasto usano il peer controllato.
