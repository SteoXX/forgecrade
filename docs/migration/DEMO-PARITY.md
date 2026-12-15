# Verifica nativa della Console demo

Verifica Linux UI-01 sul binario release, con GTK3, WebKitGTK, uno schermo Xvfb a 1600 × 1000 e una finestra ForgeCrade a 1280 × 820. I riferimenti sono i casi Console di [prototypes.spec.ts](../../legacy/tests/prototypes.spec.ts). Gli input sono stati inviati con Xdotool. Il focus è stato letto tramite AT-SPI sulla sessione D-Bus privata.

## Riproduzione

Compilare con `cargo build --locked --release -p forgecrade-desktop --bin forgecrade`. Dalla root del workspace, aprire una shell sul display di prova. `xvfb-run` sceglie un display libero a partire da `:120`.

```bash
demo_state=$(mktemp -d)
mkdir -m 700 "$demo_state"/{data,config,cache,runtime}
env HOME="$demo_state" XDG_DATA_HOME="$demo_state/data" \
  XDG_CONFIG_HOME="$demo_state/config" XDG_CACHE_HOME="$demo_state/cache" \
  XDG_RUNTIME_DIR="$demo_state/runtime" GDK_BACKEND=x11 GDK_SCALE=1 \
  xvfb-run -a -n 120 -s '-screen 0 1600x1000x24 -dpi 96' \
  dbus-run-session -- bash --noprofile --norc -i
```

Nella shell privata, avviare `./target/release/forgecrade &` e memorizzare subito `demo_pid=$!`. Quando la finestra è visibile, individuarla con `xdotool search --onlyvisible --pid "$demo_pid" --name '^Forgecrade$'`. Usare l'ID restituito con `xdotool windowfocus --sync`. Il comando `xdotool key` invia i tasti alla finestra attiva di questo display. Al termine chiudere l'app e la shell di prova. La sessione usa soltanto dati sintetici.

## Percorso verificato

| Passo | Risultato osservato |
|---|---|
| Aprire **Demo → Coda**. Dal contenuto a fuoco, premere tre volte Tab, poi Invio. | La coda contiene cinque run. Il focus raggiunge #048 **Esportazione ordini in CSV** e Invio apre il dettaglio, portando il focus nel contenuto. |
| In #048 leggere la **Timeline**, aprire **Log**, quindi **Artifact 4 → test-report.txt** e tornare a **Timeline**. | I tempi delle cinque fasi sono `0m 00s`, `2m 03s`, `4m 06s`, `6m 09s` e `8m 12s`, come nel prototipo. Il log **Sessione demo / #048** riporta gli stessi tempi. L'artifact mostra il report con esito simulato. |
| Da **Timeline** premere tre Tab e Invio. Provare Shift+Tab, Tab ed Esc. | **Sospendi** riceve il focus iniziale. Shift+Tab passa a **Chiudi** e Tab torna a **Sospendi**. Esc chiude il dialogo e restituisce il focus a **Esamina richiesta**. |
| Riaprire con Invio e confermare **Sospendi**. Premere Invio su **Riprendi revisione**, poi riaprire, premere Tab e confermare **Approva nella demo**. | Il focus segue **Riprendi revisione**, **Esamina richiesta** e il titolo **Modifica approvata**. La Timeline conserva le voci e i relativi tempi dopo la decisione. Tornando a **Coda**, rimangono quattro run e #048 esce dall'elenco. |
| In **Dati sintetici**, scegliere **Mostra coda vuota**. Ripristinare con **Ripristina dati demo**. | Il contatore passa da 4 a 0 e compare **Nessuna run**. Il ripristino riporta a cinque run e rende #048 nuovamente disponibile. |
| Aprire **Nuova run**. Scrivere `Controllo dei riferimenti` e premere Invio. In **Dati sintetici**, scegliere **Simula disconnessione**, poi **Riconnetti**. | Il campo del titolo riceve il focus. La nuova run #049 apre il proprio dettaglio e la coda sale a sei. In ripresa compaiono **Ripresa in corso…** e **Connessione ripristinata**. #049 compare una sola volta nella coda. |
| In **Coda**, scegliere **In coda** nel filtro; premere Ctrl+K, digitare `CSV`, premere Tab e Invio. | Il filtro mostra tre righe #049, #045 e #044. La scorciatoia mette a fuoco il campo della ricerca e il primo Tab raggiunge il risultato #048. Invio apre quel dettaglio. |

Le transizioni di focus dopo Esc, sospensione, ripresa e approvazione sono state riprovate a 1280 × 380. Dopo l'approvazione il titolo e tutti e quattro i lati del contorno di focus risultano visibili sotto la barra superiore.

I test su cronologia URL, ricaricamento e pagina promozionale riguardano il prototipo web e restano fuori da questa verifica GTK.
