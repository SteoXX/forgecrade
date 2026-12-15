---
name: design-taste-frontend
description: Applica Taste Skill a dashboard, landing page, redesign e review delle schermate React/Vite. Verifica gerarchia, densità, responsive, temi, stati interattivi e accessibilità.
license: MIT
---

# Taste Skill per le schermate di progetto

Adattamento da Leonxlnx. Leggi la [specifica](../../../docs/SPECIFICATION.md) §9. Identifica destinatario, decisione principale e informazioni necessarie per prenderla. In una review parti dalla schermata attuale e conserva ciò che funziona.

## Scegli composizione, movimento e densità

| Superficie | Composizione | Movimento | Densità |
| --- | --- | --- | --- |
| Dashboard e dettaglio run | Griglia stabile, righe allineate, separatori tra gruppi | Feedback breve sui cambi di stato | Regolabile, con numeri tabulari e SHA in monospace |
| Landing | Titolo concreto, azione primaria e una prova visiva del prodotto | Transizioni discrete su interazione | Più spazio tra blocchi, testo breve e leggibile |

- In dashboard rendi subito visibili blocchi, approvazioni e stato del runtime. Mostra origine e unità delle metriche. Se manca il totale, usa lo stato corrente e il tempo trascorso. Tieni rischio, destinazione e revisione accanto alla decisione. Conserva focus e posizione durante gli aggiornamenti.
- Nella landing spiega a chi serve il prodotto e cosa consente di fare. Usa una cattura autorizzata del flusso con dati sintetici o un esempio esplicitamente illustrativo. Evita promesse, clienti e risultati inventati. Su mobile disponi testo, azione e dimostrazione in ordine di lettura.
- Adatta shadcn/ui con token semantici Tailwind condivisi tra i temi chiaro e scuro. Usa una base neutra, un accento primario, colori di stato accompagnati da testo o icone, una scala tipografica coerente e spaziature ripetibili. Riserva le card ai gruppi che richiedono un confine visivo.
- Prevedi caricamento con ingombro stabile, stato vuoto con azione utile, errore recuperabile e riconnessione. Associa etichette, istruzioni ed errori ai campi. Distingui invio in corso ed esito confermato. Limita le animazioni a feedback utili e rispetta `prefers-reduced-motion`.

## Review delle schermate

1. Con [$playwright-cli](../playwright-cli/SKILL.md) confronta lo stesso flusso a larghezze desktop e mobile, ad esempio 1440 e 390 px, poi controlla i punti di rottura intermedi. Verifica entrambi i temi e testi lunghi. Se hai solo immagini, esplicita quali interazioni restano da verificare.
2. Controlla allineamenti, troncamenti, overflow e ordine di lettura. Su schermi stretti mantieni raggiungibili le azioni e limita l'eventuale scorrimento orizzontale a tabelle o DAG.
3. Verifica con la tastiera percorso del focus, apertura e chiusura dei dialoghi e ritorno al controllo iniziale. Controlla nomi accessibili, contrasto e movimento ridotto rispetto all'obiettivo WCAG 2.2 AA.
4. Per ogni problema indica schermata, stato, viewport, evidenza, impatto e correzione. Dopo una modifica ripeti lo scenario e confronta le catture prima e dopo.
