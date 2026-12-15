---
name: design-taste-frontend
description: Applica Taste Skill a dashboard, flussi operativi e review delle finestre Dioxus Desktop. Verifica gerarchia, densità, responsive, temi, stati interattivi e accessibilità.
license: MIT
---

# Taste Skill per le schermate di progetto

Adattamento da Leonxlnx. Leggi il [riferimento grafico](../../../docs/migration/DESIGN.md) e, se disponibile, la specifica privata §9. Identifica destinatario, decisione principale e informazioni necessarie per prenderla. In una review parti dalla schermata attuale e conserva ciò che funziona.

## Scegli composizione, movimento e densità

| Superficie | Composizione | Movimento | Densità |
| --- | --- | --- | --- |
| Dashboard e dettaglio run | Griglia stabile, righe allineate, separatori tra gruppi | Feedback breve sui cambi di stato | Regolabile, con numeri tabulari e SHA in monospace |

- In dashboard rendi subito visibili blocchi, approvazioni e stato del runtime. Mostra origine e unità delle metriche. Se manca il totale, usa lo stato corrente e il tempo trascorso. Tieni rischio, destinazione e revisione accanto alla decisione. Conserva focus e posizione durante gli aggiornamenti.
- Mantieni componenti Dioxus con token CSS condivisi tra i temi chiaro e scuro. Usa una base neutra, un accento primario, colori di stato accompagnati da testo o icone, una scala tipografica coerente e spaziature ripetibili. Riserva le card ai gruppi che richiedono un confine visivo.
- Prevedi caricamento con ingombro stabile, stato vuoto con azione utile, errore recuperabile e riconnessione. Associa etichette, istruzioni ed errori ai campi. Distingui invio in corso ed esito confermato. Limita le animazioni a feedback utili e rispetta `prefers-reduced-motion`.

## Review delle schermate

1. Confronta la finestra nativa con le fixture di riferimento. Prova entrambe le scale GTK, larghezze da 520 a 1440 pixel, i due temi e testi lunghi. Verifica anche le WebView native sugli altri sistemi disponibili.
2. Controlla allineamenti, troncamenti, overflow e ordine di lettura. Su schermi stretti mantieni raggiungibili le azioni e limita l'eventuale scorrimento orizzontale a tabelle o DAG.
3. Verifica con la tastiera percorso del focus, apertura e chiusura dei dialoghi e ritorno al controllo iniziale. Controlla nomi accessibili, contrasto e movimento ridotto rispetto all'obiettivo WCAG 2.2 AA.
4. Per ogni problema indica schermata, stato, viewport, evidenza, impatto e correzione. Dopo una modifica ripeti lo scenario e confronta le catture prima e dopo.
