# Forgecrade

Per pianificare lo sviluppo dopo M15 consulta lo [stato verificato](docs/STATUS.md), la [roadmap M17–M24](docs/ROADMAP.md) e il [piano M17](docs/M17-PLAN.md). Per proseguire da un nuovo thread parti dalla [guida per l’orchestratore Codex](docs/ORCHESTRATOR.md).

Il [candidato locale 1.0.0-rc.1](docs/M11.md) include una procedura Linux da copia pulita, il controllo dei prerequisiti e tre prove dalla Dashboard. Il profilo sintetico è ripetibile offline con cache pronta. Nel confronto reale con Codex un piano su tre ha completato la consegna locale. Gli altri due sono sospesi.

La [guida desktop M12](docs/M12.md) descrive il launcher Linux e i collaudi ancora necessari per Windows 11 con WSL2 e macOS su Apple Silicon con guest Linux.

Il [pilot offline M15](docs/M15.md) offre un percorso isolato su Linux x64 con progetto sintetico preconfigurato, limiti persistenti, audit e ripristino storico.

## Avvio locale

Su Linux usa Node.js 22.22.1, pnpm 11.25.0, Git con `merge-tree --write-tree` e `flock`. Esegui i comandi dalla radice del progetto. Al primo avvio, o dopo una modifica alle dipendenze, installa dal lockfile e verifica la migrazione SQLite.

```sh
pnpm install --frozen-lockfile
pnpm migrate
pnpm run local
```

`pnpm run local` compila il progetto e avvia il servizio. Apri la [landing locale](http://127.0.0.1:4317/) e seleziona **Beta locale** per raggiungere la Dashboard **Attività locali**. Il servizio ascolta su loopback e salva il database in `.forgecrade/state.sqlite`. Per fermarlo usa Ctrl+C. Per gli avvii successivi basta `pnpm run local`. Con una build già pronta puoi avviare il launcher con `pnpm desktop`.

Gli script pnpm richiedono un'installazione aggiornata. Su una macchina con tutti i pacchetti già in cache puoi installare con `pnpm install --offline --frozen-lockfile`. Il workspace esclude il postinstall di esbuild 0.28.2 e usa il binario di piattaforma incluso tra le dipendenze opzionali fissate dal lockfile.

Per seguire una richiesta, verificare i tentativi e decidere sul candidato, apri la [guida alla Dashboard](docs/M10.md).

Per registrare più repository locali e avviare richieste con controlli opzionali sulla base Git, segui la [guida Progetti Git](docs/M7.md).

Per eseguire un piano di sviluppo con due worker, QA, review e consegna su ref locale, segui la [guida Profilo Testo](docs/M8.md).

Per ispezionare un piano proposto su file autorizzati con la CLI, segui la [guida Preview locale M17](docs/M17-PREVIEW.md).

Per recuperare lavori interrotti, creare una copia privata e verificarla in una directory separata, segui la [guida al recupero locale](docs/M9.md).

Per avviare Invoice Toy dalla Dashboard con il provider reale, segui la [guida T3 e Codex](docs/LOCAL-T3.md).

Per provare la scrittura di codice e test in un worktree dedicato, segui la [guida Minutes](docs/M6.md).

## Beta locale M5

La [guida alla beta](docs/M5.md) descrive installazione offline, tre prove ripetibili, benchmark e recupero. Con le dipendenze già installate usa `pnpm run local` e apri [Attività locali](http://127.0.0.1:4317/beta). La dashboard legge i registri SQLite del task e del piano sintetici. Le decisioni possono modificare lo stato locale. La demo su `/app` resta separata.

## Durabilità locale M4

La [guida M4](docs/M4.md) descrive come sospendere, riprendere e annullare un piano sintetico, verificare i limiti e controllare il ripristino SQLite su copie temporanee. Include il banco Linux isolato per le prove di arresto e riavvio.

## Planner locale M3

La [guida M3](docs/M3.md) mostra come eseguire il piano su quattro moduli sintetici, esaminare le revisioni e decidere sull’integrazione in un riferimento Git privato della fixture. La CLI usa worker thread Node e Git locale.

## Task locale M2 e console M1

La [guida M1](docs/M1.md) descrive il workspace pnpm, le decisioni locali e le prove di recupero. Con Node.js 22.22.1 e pnpm 11.25.0 esegui

```sh
pnpm install --frozen-lockfile
pnpm run local
```

Apri [Task locale](http://127.0.0.1:4317/task) per registrare il progetto sintetico, eseguire un task in un worktree Git e decidere sul diff verificato. Il browser usa un peer simulato. La [guida M2](docs/M2.md) descrive anche la prova separata con T3 reale in isolamento.

Apri [http://127.0.0.1:4317/workspace](http://127.0.0.1:4317/workspace) per leggere lo stato e gli eventi della fixture sintetica persistiti in SQLite. L'API M1 è in sola lettura e usa dati sintetici. Con `pnpm check` esegui lint, formattazione, build e test.

## Demo M0

I due prototipi usano dati sintetici in memoria. Le azioni simulate non modificano SQLite, T3 o Git. La prova della CLI T3 si esegue a parte su un repository temporaneo.

### Avvio dei prototipi

Ambiente verificato con Node.js 22.22.1 e pnpm 11.25.0. Dalla radice del progetto esegui

```sh
pnpm install --frozen-lockfile
pnpm dev
```

- **Landing** · [http://127.0.0.1:5173/](http://127.0.0.1:5173/). Avvia la demo o seleziona una stazione per seguire la commessa #048 tra analista, architetto, sviluppatore e revisore. L’animazione parte su richiesta e si può interrompere. Su mobile viene caricata l’immagine leggera.
- **Console** · [http://127.0.0.1:5173/app](http://127.0.0.1:5173/app). Apri Coda → #048 → Timeline, Log o Artifact → Esamina richiesta → Approva nella demo. Puoi anche sospendere la revisione e riprenderla. Su mobile la coda è nel menu in alto a sinistra.
- **Scenari** · Seleziona Dati sintetici per svuotare la coda, simulare una disconnessione o ripristinare gli esempi. Riconnetti conserva le decisioni della sessione. Ricaricando la pagina si riparte dai dati iniziali. Non usare dati reali.

Il client usa React e Vite con TypeScript strict. I due percorsi condividono token Tailwind, tipografia, marchio e componenti locali ispirati a shadcn/ui con primitive Radix. Le viste sono caricate separatamente. La demo non richiede un server API.

## Controlli ripetibili

```sh
pnpm typecheck
pnpm format
pnpm test
pnpm screenshots
```

`pnpm test` e `pnpm screenshots` eseguono ciascuno la build e aprono temporaneamente l’anteprima su loopback, porte 4173, 4174 e 4175. Su Linux x64 Playwright Test usa il canale Chrome già installato. Su Linux ARM64 usa Chromium di sistema in `/usr/bin/chromium`, percorso ancora da qualificare. Con Chromium predisposto per la versione di Playwright nel lockfile puoi usare `PW_CHANNEL=chromium pnpm test`. Con `pnpm test` vengono eseguiti anche i test sintetici dell’adapter e dei controlli Git, ripetibili separatamente con `pnpm test:harness`. La suite browser copre flussi, tastiera, focus, contrasto con axe, movimento ridotto, assenza di overflow e richieste di rete del client. Le schermate restano locali in `docs/evidence/ui/` per landing e demo M0 e in `docs/evidence/m1/` per il workspace M1.

Per riprodurre le prove su T3 Code v0.1.16 segui [M0](docs/M0.md). Il banco di prova e il provider sintetico sono in [m0/](m0/). L’adapter CLI T3 del servizio M2 è in [packages/runtime](packages/runtime/src/task.ts). Vedi [ADR-001](docs/ADR-001.md) per responsabilità e limiti e [piano M1](docs/M1-PLAN.md) per i criteri delle fondazioni locali.

## Risorse visive

L’illustrazione della linea di produzione è stata generata per il prototipo e salvata in due formati WebP locali. Il marchio è un SVG originale. Le fonti dei caratteri sono Geist, Newsreader e IBM Plex Mono distribuiti tramite Fontsource. Il server locale espone gli [avvisi dei caratteri, di shadcn/ui e di Tailwind CSS](public/licenses/) su rotte esplicite sotto `/licenses/`, con gli stessi nomi dei file. Vite genera `/licenses/bundle.json` a ogni build con i testi di licenza delle dipendenze JavaScript incluse nel client, tra cui Zod.
