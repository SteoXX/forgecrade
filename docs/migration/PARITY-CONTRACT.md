# Contratto di confronto

Destinazione autonoma Rust senza binding. La baseline immutabile è `204c451cc65299db1721692c6fab1f063d06cfd9`. Un confronto usa la stessa fixture sintetica e le stesse scelte su copie indipendenti. Nessuna chiamata a provider reali, nessuna lettura della directory operativa dell'utente.

| Unità | Esito da confrontare |
|---|---|
| Comando e transizione | Accettazione o classe di rifiuto, stato, versione, payload, autorizzazione, operazioni esterne effettive e loro ordine. |
| Registro e archivio | Schema, chiavi, relazioni, integrità, sequenze, replay, decisioni già consumate, arresto e riapertura di una copia. |
| Processo e CLI | Argomenti separati, exit code, output tipizzato, correlazione, ricevute, limiti, cancellazione e riconciliazione. |
| Git | Commit e genitori, alberi e byte dei file, ref, indice originale e assenza di scritture non autorizzate. |
| UI | Stato dopo ogni azione, raggiungibilità da tastiera, focus, accessibilità, resa di entrambe le densità e dei temi a viewport e DPI comparabili. |

Ammesse differenze di testo diagnostico, tempi osservati, posizione delle directory temporanee e ID casuali con corrispondenza biunivoca. Nessuna normalizzazione di digest firmati dal piano, scadenze logiche, ordinamento delle ricevute o stato incerto. Il trasporto HTTP e le route promozionali escono dallo scope desktop. Un'operazione non isolabile rimane indisponibile e viene indicata come limite. La matrice specifica test ed evidenza per unità. Registrare casi confrontati, differenze ed esclusioni separatamente. Una suite verde per un profilo non certifica gli altri.
