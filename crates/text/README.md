# Profilo Testo locale

`forgecrade-text` coordina il flusso locale deterministico per le coppie
`index.mjs` e `index.test.mjs`, oppure `label.mjs` e `label.test.mjs`.
La composizione verifica il commit del progetto registrato. Il lancio scrive
l'autorizzazione in SQLite prima di preparare un repository isolato. Ogni
tentativo ha una propria prenotazione, un worktree privato e un esito vincolato
agli SHA verificati.

La QA esegue criteri indipendenti e test del candidato. Una correzione ai test
richiede un'asserzione comprovata e conserva l'ordine degli input. Un revisore
indipendente verifica che la regressione fallisca sulla base. L'operatore
approva un solo SHA entro la scadenza. La consegna crea la ref privata sul
repository del progetto lasciando intatti branch, indice e checkout. La ripresa
osserva ricevute, oggetti e reflog. Un effetto non confermato resta sospeso.

## Esecuzione e limiti

- Il runtime Node dei progetti sintetici è uno strumento esterno facoltativo.
  La QA e la review lo avviano soltanto in un sandbox Linux qualificato.
  Senza isolamento o strumento richiesto il lancio viene rifiutato.
- I journal esistenti sono riletti dalla persistenza. Le esecuzioni T3 del
  profilo Testo e l'adozione dei worktree creati dal codice legacy richiedono
  ancora un port verificato. Rimangono sospesi i tentativi il cui effetto non
  è verificabile.
- Il coordinatore si usa da un worker asincrono. Una pausa separata registra
  lo stop nel journal anche mentre il worker è attivo. Gli eventi di lavoro
  possono far avanzare il journal durante una chiamata al coordinatore.

## Prove

```sh
cargo test -p forgecrade-text --locked
FORGECRADE_REQUIRE_TEXT_SANDBOX=1 cargo test -p forgecrade-text --locked
```

La seconda invocazione richiede la prova positiva di QA, review, consegna
e recupero con isolamento reale. Entrambe usano SQLite e repository Git
temporanei, senza provider reale o repository personali.

## Catalogo sintetico M14

Il catalogo è un banco esplicito, separato dal profilo ordinario
e dal pilot M15. Il banco crea una copia nuova e associa il suo percorso
e l'identità Git mediante `TextWorkflow::with_catalog`. Il profilo ordinario
continua ad accettare soltanto la propria coppia piatta. Il commit della
fixture è `067043b33c85fa9af8893f79bed14a6899802221` e l'albero congelato della
libreria è `7b4181775e58ef4120d5d5c559b0839ec68ccc5d`.

Il percorso di prova ricostruisce 1.029 file versionati e autentica in un
unico batch gli oggetti raggiungibili dal solo SHA previsto. Gli unici file
modificabili sono `index.mjs` e `index.test.mjs`. Prima del gate, il sandbox
verifica le 1.024 pagine generate, i 12 controlli indipendenti e il fallimento
della regressione sulla base. Il trasferimento rispetta la stessa approvazione
durabile del profilo Testo e ricontrolla il grafo sul repository di destinazione.

```sh
FORGECRADE_REQUIRE_TEXT_SANDBOX=1 cargo test -p forgecrade-text --locked catalog_
```

Le prove sottraggono un oggetto della libreria prima della pubblicazione e,
su una copia separata, dopo l'effetto Git e prima della conferma. Nel primo
caso il riferimento privato resta assente. Nel secondo caso, dopo il
ripristino dell'oggetto, la riconciliazione
osserva la ref attribuita una sola volta e conserva la bozza dell'operatore.
Il confronto fra bracci, l'interfaccia browser storica e il provider reale
non sono inclusi nella prova Rust del banco sintetico.

Il protocollo originale è in [M14](../../docs/M14.md).
