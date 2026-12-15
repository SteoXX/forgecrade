# Registro di migrazione

I codici MIG riguardano il porting. Le issue di prodotto rimangono nel tracker.

| Fase | Stato al 15 dicembre 2026 | Riscontro |
|---|---|---|
| MIG-00 | Completata | `31d35d7` su `204c451`, SHA remoto verificato. #31 separata. |
| MIG-01 | In corso | Confronto suite legacy in copia isolata, inventario, contratti e riferimenti visivi. |
| MIG-02 e 03 | Prossime | Workspace Cargo, toolchain fissata, dipendenze desktop, controlli. |
| MIG-04 e 05 | Analisi | Dominio per profilo, compatibilità dei journal principali v1–5 e preview v2. |
| MIG-06 a 12 | Da eseguire | Git, runtime, motore, T3, desktop, piattaforme, parità, pacchetti. |
| MIG-13 | Condizionata | Rimuovere solo le unità sostituite e verificate. |
| MIG-14 e 15 | Da eseguire | Review indipendente, correzioni, documenti, push e PR senza merge. |

I pacchetti di sviluppo GTK e WebKitGTK mancano sull'host. Estratti da pacchetti Ubuntu in una directory temporanea insieme a Xvfb senza modifiche al sistema. Nextest, cargo-deny e cargo-llvm-cov provengono dai rispettivi archivi ufficiali con digest verificati. La CI originale verde include 78 esclusioni. Prossimo riscontro richiesto, confronto sulla stessa fixture indipendentemente dal trasporto.
