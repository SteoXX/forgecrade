# Checkpoint prima della migrazione desktop

Rilevazione del 15 dicembre 2026 alle 01:58 CET. Repository [SteoXX/forgecrade](https://github.com/SteoXX/forgecrade). Il branch di partenza `main`, HEAD, `origin/main` e la ref remota verificata con `git ls-remote` concordano su **204c451cc65299db1721692c6fab1f063d06cfd9**. Worktree nuovo su `rewrite/rust-desktop`. Il checkout originale ha una modifica locale a `.gitignore` e materiale privato escluso dalla baseline. Non trasferirli. I worktree esistenti restano al loro posto.

## Previous implementation session

Previous Codex implementation thread:

[Resume previous implementation session](<PREVIOUS_CODEX_THREAD_URL>)

Thread identifier:
<PREVIOUS_CODEX_THREAD_ID>

Last implemented feature:
Offline Coda review veto requiring an observed counterexample (unmerged draft #31). Last integrated feature was the authorized M17 DAG through candidate QA (#30).

Resume development only after the Rust migration has been
completed and approved.

## Provenienza e stato effettivo

- Ultima milestone funzionale integrata M15, [pilot Linux offline, PR 19](https://github.com/SteoXX/forgecrade/pull/19). M16 resta nel backlog. La migrazione non certifica le milestone.
- M17 in corso. [Piano e handoff, PR 27](https://github.com/SteoXX/forgecrade/pull/27) a `e591a49`. [PR 29](https://github.com/SteoXX/forgecrade/pull/29) per [#20](https://github.com/SteoXX/forgecrade/issues/20) fixture e oracolo Coda, [PR 28](https://github.com/SteoXX/forgecrade/pull/28) per [#21](https://github.com/SteoXX/forgecrade/issues/21) preview persistita. Entrambe indipendenti, chiuse e integrate.
- [PR 30](https://github.com/SteoXX/forgecrade/pull/30) per [#22](https://github.com/SteoXX/forgecrade/issues/22), chiusa, dipende da #20 e #21. Ultima funzione integrata e verificata nei limiti della CI, DAG offline autorizzato fino alla QA del candidato con controllo di autorità e limiti. Testa `664812695fcbbbbd95928afdddc547500f0d7096`, merge `2a8ebdbdce3d9679ed995cbf8b41a3cb5b11efab`. I due commit successivi su main riguardano le skill. Il backup locale divergente contiene commit sulle skill, non un prodotto più avanzato.
- [#23](https://github.com/SteoXX/forgecrade/issues/23) aperta, dipende da #22. Unica PR aperta al controllo, [draft 31](https://github.com/SteoXX/forgecrade/pull/31) su `codex/m17-23-delivery`, sei commit oltre la base comune `2a8ebdb`, ultimo `6d4f785aeb3842ce346f01ad0daaa83cff249ce7`. Review, correzioni, decisione sull'esatto SHA e ref privata con riconciliazione. Ultima modifica impone il controesempio osservato per il veto. [CI riuscita](https://github.com/SteoXX/forgecrade/actions/runs/49401725259), nessuna review registrata. La PR riporta Q1 e Q2 3/3 su un precedente candidato, non è prova sullo SHA corrente. Conservare separatamente e riesaminare il delta prima dell'integrazione.
- Dipendenze dirette lette su GitHub. [#24](https://github.com/SteoXX/forgecrade/issues/24) T3 con peer offline e [#26](https://github.com/SteoXX/forgecrade/issues/26) manifest riproducibile M18 attendono #23. [#25](https://github.com/SteoXX/forgecrade/issues/25) confronto reale attende #24 e consenso live distinto. Tutte aperte. Nessuna issue avanzata con questo checkpoint.

## Perimetro dell'implementazione

Consultare [stato storico](../STATUS.md), [roadmap](../ROADMAP.md), [piano M17](../M17-PLAN.md), [preview](../M17-PREVIEW.md) e [workflow obiettivo](../WORKFLOWS.md). I percorsi di codice sotto si riferiscono alla baseline.

- Operativi su fixture dichiarate, con prove per profilo, sono task e piano Invoice, corsie concorrenti e conflitto, approvazioni e audit, Minutes, registrazione di progetti Git e richieste, trasformazioni Testo, dashboard, storico, ripristino, pilot e Coda A–C. Le azioni della CLI oltre la dashboard fanno parte del perimetro.
- Il dominio e i contratti in `packages` distinguono profili chiusi. `apps/local` coordina runner, Git e T3. SQLite v5 conserva lo stato operativo, con journal separato per la preview. Snapshot storici non riattivano sessioni. Il client è React/Vite con API Fastify ed eventi locali. I bridge in `scripts` richiedono anche Python. Le scelte di stack vengono sostituite dal mandato desktop.
- [ADR-001](../ADR-001.md) e [ADR-002](../ADR-002.md) mantengono T3 Code 0.1.16 esterno, CLI pubblica, un proprietario per run, nessun reinvio per ricevuta incerta. Decisioni vincolate a effetto, tentativo e revisione. Git privato e runner isolato sono garanzie distinte. Niente promozione da fixture a provider reale.
- Parziali la generalità dei piani, il supporto ai progetti reali, il recupero delle sessioni e la qualifica del runtime. Limiti noti su Linux x64 fidato, namespace e Bubblewrap, permessi T3, esiti incompleti delle prove live, costi e confrontabilità dei benchmark. Debito di manutenzione nei duplicati di validazione, nei contratti tra processi e nei diversi journal. M18–M24, flussi generali da specifica a PR, diagnosi e nuovo software sono pianificati, senza evidenza di qualifica.

## Prove e ripresa

La [CI del commit di partenza](https://github.com/SteoXX/forgecrade/actions/runs/49433071949) ha eseguito due migrazioni a v5 e `pnpm check`. Log letti al checkpoint, suite harness 5/5, engine 12/12, bridge Python 11 test, locale 270/324 con 54 esclusioni, Playwright 60 superati e 24 saltati. Lo stato verde non copre gli skip, gli smoke separati, altre piattaforme o nuove inferenze. Nessuna nuova prova live. Le verifiche successive sono nel registro di migrazione.

Dopo approvazione della migrazione rileggere [istruzioni di ripresa](RESUME-DEVELOPMENT.md). Confrontare `git log 204c451..codex/m17-23-delivery`, `git diff 2a8ebdb...codex/m17-23-delivery`, stato di #31, review, test e dipendenze GitHub aggiornati. Primo compito funzionale se ancora aperto è riconciliare il lavoro #23, portarne i criteri e le prove sul motore approvato e ripetere Q1/Q2. Non rieseguire effetti incerti. Solo dopo l'accettazione rivalutare #24 e #26, senza partire automaticamente.
