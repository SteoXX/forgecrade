---
name: vercel-react-best-practices
description: Usa le pratiche di Vercel per implementare, rifattorizzare e rivedere frontend React con Vite, soprattutto per richieste dati, dimensione del bundle, hook, rendering e liste live.
license: MIT
---

# Vercel React Best Practices per React e Vite

Adattamento delle regole di Vercel Engineering per il client della [specifica](../../../docs/SPECIFICATION.md) §§3, 4, 8–10. Parti dal flusso percepito dall'utente. Verifica prima le richieste in serie e il JavaScript iniziale, poi il costo degli aggiornamenti.

## Dati e caricamento

- **async-defer-await, async-parallel** — Verifica prima selezione e permessi. Avvia insieme le letture indipendenti, ad esempio stato del runtime e coda. Usa query parallele o `Promise.all` se condividono l'esito. Se un pannello può fallire da solo, dagli uno stato di errore separato. Attendi l'ID del run prima di leggerne i task.
- **bundle-conditional, bundle-preload** — Carica DAG, grafici ed editor diff al primo utilizzo con `lazy(() => import('./RunGraph'))` a livello di modulo e `Suspense` vicino al pannello. Usa percorsi analizzabili da Vite. Mantieni navigazione e comandi disponibili. Valuta il precaricamento al focus o al passaggio del puntatore solo se utile e senza avviare mutazioni.
- Riusa la cache delle query del progetto. Includi progetto, run e filtri rilevanti nella chiave. Annulla richieste obsolete con `AbortSignal`. Evita una seconda copia dei dati server nello stato UI. Salva solo preferenze minime e versionate, validate anche alla lettura.

## Aggiornamenti frequenti

- **client-event-listeners** — Condividi il flusso SSE per ambito, deduplica gli eventi e rimuovi listener e connessione al cambio di ambito o allo smontaggio. Verifica che il ciclo di montaggio e pulizia in Strict Mode non lasci sottoscrizioni doppie.
- **rerender-derived-state-no-effect, rerender-move-effect-to-event** — Deriva conteggi e filtri durante il render. Avvia una decisione dall'handler del clic e attendi conferma del backend. Usa gli effetti per sincronizzare sistemi esterni, con dipendenze complete e pulizia simmetrica.
- **rerender-functional-setstate, rerender-no-inline-components** — Per aggiornamenti basati sul valore precedente usa la forma funzionale. Dichiara i componenti fuori dal render del genitore e usa ID stabili come chiavi. Un nuovo evento deve preservare selezione, focus e scroll.
- **rerender-use-deferred-value** — Se il filtro blocca la digitazione, mantieni immediato l'input e differisci solo il rendering dei risultati costosi. Isola il sottoalbero o memorizza il calcolo misurato. Mostra quando i risultati sono arretrati. Aggiorna subito permessi e stato delle approvazioni.
- **js-index-maps, js-tosorted-immutable, rendering-content-visibility** — Per lookup ripetuti indicizza per ID. Ordina una copia dei dati. Per timeline lunghe confronta paginazione e `content-visibility: auto` con spazio riservato, verificando navigazione da tastiera e stabilità del layout.

## Verifica

Ripeti lo stesso scenario con la stessa fixture. Confronta richieste duplicate e sequenziali, chunk iniziali della build Vite e render nel Profiler React secondo il problema. Riporta cosa hai misurato e copri il comportamento con un test. Evita stime di velocità senza misure.
