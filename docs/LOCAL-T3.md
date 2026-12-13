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

`FORGECRADE_CODEX_BINARY` indica il binario nativo, con l'helper nella stessa directory. Se Codex usa un percorso autenticato diverso da `~/.codex/auth.json`, indica quel file con `FORGECRADE_CODEX_AUTH`. Il launcher richiede l'autenticazione ChatGPT preesistente. Lo stato T3 della fixture è in `.forgecrade/t3-plan/`, con un SQLite separato e porte 4317 e 38241 riservate al loopback. Per riprendere da quella directory riusa gli stessi comandi. Con una build pronta è sufficiente `node apps/local/dist/cli.js serve-t3` con le stesse variabili.

Apri la [landing locale](http://127.0.0.1:4317/), seleziona **Beta locale** e **Avvia piano con Codex**. La sezione **Diff e test** mostra gli SHA e le evidenze dei turni. **Esamina richiesta** mostra lo SHA candidato con la destinazione `refs/forgecrade/private/invoice`. **Approva integrazione** crea il riferimento nel solo repository sintetico. La Dashboard mostra lo SHA integrato dopo il controllo Git.

## Esecuzione e recupero

ForgeCrade prenota i task in SQLite. T3 crea i thread e i worktree sullo SHA passato dalla prenotazione. I turni GPT-6 Luna low leggono i file della fixture e restituiscono i risultati. ForgeCrade registra i commit dei produttori dopo la verifica della risposta e controlla i file e i valori del candidato finale. Un thread separato esamina il candidato in un proprio worktree in sola lettura. Il gate registra lo SHA già testato e revisionato. Al consumo della decisione ForgeCrade ricontrolla le revisioni e usa una transazione Git che verifica la base, HEAD del candidato e i rami dei thread prima di creare la ref privata.

Il processo Codex usa una radice separata e worktree montati in sola lettura. Il suo profilo limita le chiamate dei tool a letture senza rete o approvazioni e maschera il file di autenticazione. Il launcher verifica questi limiti all'avvio del processo. Il proxy del processo accetta tunnel TLS per `chatgpt.com:443` e `auth.openai.com:443`. L'autenticazione è montata in sola lettura e l'applicazione inoltra al modello solo il brief sintetico e il checkout della fixture.

Prima di chiedere un turno ForgeCrade registra l'intento. Su riavvio ricerca lo stesso thread pubblico T3, convalida run, SHA e worktree e usa l'esito durevole. Se mancano elementi sufficienti la Dashboard mostra **Da riconciliare**. **Riconcilia piano** ripete la lettura dello stesso intento. Un nuovo collaudo richiede uno stato iniziale vuoto. Per conservare le evidenze precedenti, chiudi il servizio e archivia la sua directory di stato in un percorso locale privato prima di ripartire.

## Verifiche

`pnpm check` usa il peer controllato per le prove di resilienza e continua a coprire i flussi sintetici. Per il collaudo reale, usa la Dashboard T3 con stato nuovo già in ascolto e lancia

```sh
FORGECRADE_T3_LIVE=1 pnpm exec playwright test tests/t3-live.spec.ts --project=desktop --output .forgecrade/evidence/codex-live
```

Il test esegue avvio e approvazione nel browser e conserva screenshot locali dei turni, del gate e dello SHA integrato.

## Collaudo del 13 dicembre 2026

Checkout di partenza `5c360d989e4c25f80486c9890a0de2c3c686b91e`. HADES-Ubuntu, Chrome 158.0.8127.36, Node.js 22.22.1, pnpm 11.25.0 e SQLite schema v4. L'installazione da lockfile, la doppia migrazione e l'avvio da landing sono stati verificati nel checkout principale.

La prova nominale con T3 0.1.16 e Codex reale è partita dalla landing e si è conclusa con l'approvazione nella stessa sessione Chrome. Il repository sintetico aveva zero remoti. I quattro turni hanno usato GPT-6 Luna low, profilo in sola lettura e approvazioni disabilitate. Le osservazioni di avvio e completamento vengono dal protocollo del provider. Gli ID di thread, run e worktree sono abbreviati.

| Task | Thread | Turno | Worktree | Intervallo dal piano | SHA in ingresso | SHA prodotto |
| --- | --- | --- | --- | --- | --- | --- |
| net | `…1c11623f` | `…1c11623f:ordinal:1` | `…71f6486a` | 3.807–6.357 ms | `bf78f7b526ae81e341f5ca06cf331e1a44c530d2` | `ba8933419c59c06f32e92c423283ea1bc7ca37ad` |
| tax | `…562e0723` | `…562e0723:ordinal:1` | `…ede47ab9` | 3.809–6.305 ms | `bf78f7b526ae81e341f5ca06cf331e1a44c530d2` | `1854ffdd11f9e7d8e417397be56f6c6619870a69` |
| total | `…658ac418` | `…658ac418:ordinal:1` | `…e0710b54` | 8.161–10.544 ms | `d7932d2d2763cc5b2334671f256208e51b25c11e` | `a188c6ddff71b34e87708aaaddb22c5b2e4f18d9` |
| Review | `…8cf29e6a` | `…8cf29e6a:ordinal:1` | `…a28ac23d` | 12.695–20.841 ms | `a188c6ddff71b34e87708aaaddb22c5b2e4f18d9` | Favorevole |

I due produttori hanno lavorato per 2.496 ms in sovrapposizione. Il commit di partenza di `total` ha come genitori i due commit in tabella. I test aritmetici del candidato sono passati. Lo SHA del candidato `a188c6ddff71b34e87708aaaddb22c5b2e4f18d9` coincide con quello revisionato, mostrato nel gate, approvato e pubblicato nella ref privata. Le catture locali mostrano i turni, il gate e l'esito. La vista delle evidenze è stata controllata anche a 390 px.

Le tre prove Playwright separate con il peer controllato hanno verificato il recupero da ricevuta persa dopo il completamento, la pausa con esito non ricostruibile e il rifiuto di una mutazione dopo la registrazione dell'approvazione. Nel primo caso il riavvio ha conservato quattro invii unici e cinque commit raggiungibili, inclusi seed e unione dei produttori. Nel secondo sono rimasti due invii e la UI ha mostrato **Da riconciliare**. Nel terzo la UI ha mostrato **Integrazione invalidata** e la ref privata era assente. La perdita di ricevuta e il riavvio sono stati collaudati con il peer controllato.
