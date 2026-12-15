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
  profilo Testo, il catalogo con libreria M14 e l'adozione dei worktree di
  tentativi creati dal codice legacy richiedono ancora un port verificato.
  Rimangono sospesi i tentativi il cui effetto non è verificabile.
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
