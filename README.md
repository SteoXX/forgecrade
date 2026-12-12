# Forgecrade

Due prototipi navigabili e una prova di integrazione locale con T3 Code. I prototipi usano dati sintetici in memoria. I comandi della console non invocano T3, Git o un provider. La prova T3 si esegue a parte su un repository temporaneo.

## Avvio dei prototipi

Ambiente verificato con Node.js 22.22.1 e pnpm 11.25.0. Dalla radice del progetto esegui

```sh
pnpm install --frozen-lockfile --ignore-scripts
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

`pnpm test` e `pnpm screenshots` eseguono ciascuno la build e aprono temporaneamente l’anteprima su loopback, porta 4173. Playwright Test usa il canale Chrome già installato. Con Chromium predisposto per la versione di Playwright nel lockfile puoi usare `PW_CHANNEL=chromium pnpm test`. Con `pnpm test` vengono eseguiti anche i test sintetici dell’adapter e dei controlli Git, ripetibili separatamente con `pnpm test:harness`. La suite browser copre flussi, tastiera, focus, contrasto con axe, movimento ridotto, assenza di overflow e richieste di rete del client. Le schermate sono scritte sotto `docs/evidence/ui/` e restano locali.

Per riprodurre le prove su T3 Code v0.1.16 segui [M0](docs/M0.md). L’adapter e il provider sintetico sono in [m0/](m0/). Vedi [ADR-001](docs/ADR-001.md) per responsabilità e limiti e [piano M1](docs/M1-PLAN.md) per le decisioni da approvare.

## Risorse visive

L’illustrazione della linea di produzione è stata generata per il prototipo e salvata in due formati WebP locali. Il marchio è un SVG originale. Le fonti dei caratteri sono Geist, Newsreader e IBM Plex Mono distribuiti tramite Fontsource. Gli avvisi dei caratteri e di shadcn/ui sono in [public/licenses](public/licenses/).
