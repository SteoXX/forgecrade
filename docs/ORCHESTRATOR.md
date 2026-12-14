# Orchestratore Codex · Avvio e ripresa

## Primo messaggio per un nuovo thread

> Apri il worktree di pianificazione di ForgeCrade sul branch `codex/m17-planning` o la revisione integrata che contiene `docs/ORCHESTRATOR.md`. Segui questo runbook e le istruzioni applicabili. Riconcilia HEAD, origin/main, worktree, GitHub e prove prima di agire. Riporta il prossimo insieme di issue indipendenti, i blocchi e i riferimenti mancanti. Avvia esclusivamente la milestone e le issue autorizzate nel mio messaggio. In mancanza di incarico operativo resta in pianificazione. Nessun permesso precedente si estende automaticamente a nuovi effetti.

## Prima di assegnare un lavoro

1. Leggere le istruzioni globali e di progetto attive, poi [preparare il worktree](#worktree-e-materiale-locale). Verificare `git status --short --branch`, `git worktree list`, `git rev-parse HEAD`, `git ls-remote origin refs/heads/main`. Se necessario aggiornare il solo riferimento remoto con `git fetch --no-tags origin main` e confrontare `git rev-list --left-right --count HEAD...origin/main`. Non aggiornare, ripulire o spostare checkout esistenti.
2. Leggere soltanto la sezione pertinente di [STATUS](STATUS.md), la sezione della [roadmap](ROADMAP.md), [issue con milestone](https://github.com/SteoXX/forgecrade/milestones) e dipendenze aperte e chiuse. Controllare PR, commenti, ultimi SHA, esiti CI e review. Con `gh api repos/SteoXX/forgecrade/issues/NUMERO/dependencies/blocked_by` leggere i predecessori diretti. Una issue chiusa senza commit verificato nella base o evidenza richiesta non sblocca il lavoro.
3. Separare SHA del piano e SHA del software. Finché i documenti sono locali, ottenere il primo con `git rev-parse codex/m17-planning` e leggere i file dal relativo worktree o con `git show codex/m17-planning:docs/M17-PLAN.md`. Non presumere che siano su main. Se il ref manca, trovare la revisione documentale integrata o recuperare il pacchetto autorizzato. Non inventare i contratti mancanti.
4. Per M17 partire dal [contratto v1](M17-PLAN.md#contratto-di-raccordo-v1) e dal singolo paragrafo della issue. [A](https://github.com/SteoXX/forgecrade/issues/20) usa fixture, oracolo e [benchmark](BENCHMARK.md). [B](https://github.com/SteoXX/forgecrade/issues/21) usa preview, [regole comuni](WORKFLOWS.md#regole-comuni) e journal. Possono partire sulla stessa base in worktree diversi con aree disgiunte. Per C verificare che entrambi gli SHA approvati siano presenti nella base comune. Non eseguire merge impliciti. Per E consultare [ADR-002](ADR-002.md). F richiede consenso live distinto.

## Worktree e materiale locale

Il lavoro di pianificazione ha trovato nel checkout principale `AGENTS.md`, quattro directory `.agents/skills/` e `docs/SKILL-SOURCES.md` non tracciati, più `docs/SPECIFICATION.md` v1.1 ignorato. Una nuova copia Git al commit M15 non li contiene. Non versionare questi file, né creare un `AGENTS.md` concorrente sul branch documentale. Questa guida pubblicabile conserva le regole operative condivise. Il thread iniziale deve richiamarla esplicitamente.

- Creare un worktree Git dedicato da SHA completo verificato, con nome nuovo e branch `codex/<incarico>`. Nell'app usare lo spazio gestito per worktree e allegare il checkout alla chat. Niente stash, reset o riuso di una directory già occupata. Un worktree separa il lavoro Git, la sandbox limita i permessi.
- Identificare la root privata indicata dall'operatore, su questa macchina il checkout principale elencato da `git worktree list`. Verificare prima della lettura i percorsi canonici e la provenienza. Consultare da quella root le istruzioni originali, il registro e le sole sezioni richieste della specifica. M17 usa §§2, 4–8, 10. UI anche §9. Il piano storico dell'allegato non avvia attività. Tenere un inventario **privato** di percorso relativo, versione e SHA-256 dei file necessari. Confrontarlo all'inizio e alla ripresa. Non includere contenuti o percorsi personali in issue, diff, prompt di altri progetti o log.
- Preferire la lettura esplicita dei file autorizzati nella root di origine e fornire ai worker solo riferimenti pertinenti. Se un ambiente isolato richiede discovery locale, materializzare **prima del nuovo thread** solo i testi e le licenze approvati, preservando la struttura relativa in una copia di lavoro privata e vuota. Nessuna sovrascrittura, link o copia indiscriminata. Verificare i digest, la visibilità nel cwd e che i file privati restino fuori dall'indice. Aggiungere al commit solo percorsi espliciti, ispezionare `git diff --cached --name-only`. Se manca accesso a una regola obbligatoria fermare solo l'incarico interessato. Nessuna condivisione automatica di home, profili, dati, archivi o credenziali.
- Verificare catena [AGENTS.md](https://learn.chatgpt.com/docs/agent-configuration/agents-md) dalla root al cwd, override e possibili troncamenti. La [copia dei file ignorati dell'app](https://learn.chatgpt.com/docs/environments/git-worktrees#copy-ignored-local-files-into-managed-worktrees) riguarda worktree locali gestiti e può includere `AGENTS.override.md`. Non affidarsi a `.worktreeinclude` con `git worktree add`. Non introdurre glob di copia.
- Per le [skill](https://learn.chatgpt.com/docs/build-skills) distinguere quelle realmente attive nel cwd dai file presenti. Ispezionare catalogo della sessione o `skills/list` quando disponibile, origine, stato e omonimie. Leggere il relativo `SKILL.md` prima del lavoro. Una lettura esterna non rende la skill automaticamente rilevabile. Verificare disponibilità dei [subagent](https://learn.chatgpt.com/docs/agent-configuration/subagents) dal client corrente. Non importare TOML personali nel repository.

| Incarico                                                         | Lettura mirata                                                |
| ---------------------------------------------------------------- | ------------------------------------------------------------- |
| API Fastify, contratti, T3, approvazioni, persistenza o recovery | `factory-backend`, registro fonti, profilo e test coinvolti   |
| Componenti React/Vite, rendering o caricamento                   | `vercel-react-best-practices`                                 |
| Progettazione o review visiva e accessibilità                    | `design-taste-frontend`                                       |
| Ispezione browser, screenshot o riproduzione                     | `playwright-cli`, mantenere le regressioni in Playwright Test |

Nel rilevamento iniziale i profili personali disponibili erano `explorer`, `researcher`, `architect`, `worker` e `reviewer`. La disponibilità in una chat non certifica l'accesso dal prodotto. Le skill locali per specifiche, ticket e handoff con invocazione automatica disattivata non sono dipendenze. Non usare il file di configurazione di un ruolo come unica garanzia di sola lettura.

### Verifica locale ripetibile

Questi controlli richiedono solo lettura. Eseguirli nella root del worktree, con `SOURCE_ROOT` impostata sul checkout privato verificato. Il confronto non trasferisce alcun file. I digest servono all'inventario locale e non vanno pubblicati.

```sh
(
  set -eu
  : "${SOURCE_ROOT:?indicare la root privata verificata}"
  for rel in AGENTS.md docs/SKILL-SOURCES.md docs/SPECIFICATION.md \
    .agents/skills/{factory-backend,vercel-react-best-practices,design-taste-frontend,playwright-cli}/SKILL.md
  do
    test -f "$SOURCE_ROOT/$rel" && test ! -L "$SOURCE_ROOT/$rel" || exit 1
    (cd "$SOURCE_ROOT" && sha256sum -- "$rel")
    if test -e "$rel"; then
      test ! -L "$rel" && cmp -s -- "$SOURCE_ROOT/$rel" "$rel" || exit 1
    else
      printf '%s esterno al worktree\n' "$rel"
    fi
  done
)
```

Usare Bash o Zsh su Linux. Confermare a parte la selezione delle istruzioni nel nuovo thread. Una differenza tra fonti richiede di identificare la revisione applicabile, senza sovrascrivere nessuna delle due.

## Ciclo per issue

- **Mandato.** Preparare un pacchetto con issue e criteri, SHA base e piano, predecessori verificati, aree assegnate, file vietati, limiti, skill e output atteso. Separare decisioni umane da dubbi tecnici risolvibili. AFK copre il lavoro locale delegato. HITL impone pausa al relativo gate. Usare subagent solo su incarico consentito e indipendente. Iniziare con al massimo due autori e una build pesante per host. Un contratto condiviso ha un solo proprietario.
- **Verifica.** Solo durante lo sviluppo autorizzato, usare Node e pnpm fissati nel progetto, ambiente senza flag live, installazione da lockfile e cache autorizzata. Su copia di prova pulita eseguire `pnpm migrate` due volte, `pnpm check` e le prove specifiche della issue. Verificare separatamente gli smoke richiesti, gli skip e i prerequisiti Linux. Nessun avvio T3 reale con credenziali, repository esistente o esterno, prova a pagamento, push, PR, merge o deploy senza consenso esplicito pertinente. Usare dati sintetici e prove redatte.
- **Review.** Sessione indipendente con criteri, SHA, diff e ricevute. Restituire esito, finding con posizione, riproduzione e severità, verifiche mancanti. Nuovi test e nuova review dopo ogni modifica, massimo due correzioni prima di sospendere. Nessuna chiusura per sola dichiarazione dell'autore. Verificare l'esito Git e CI sull'esatto candidato.
- **Passaggio di consegne.** A ogni stop riportare nel thread issue, SHA del piano, base e candidato, branch/worktree, modifiche non committate, ultima prova e suo limite, effetti confermati o incerti, decisioni mancanti e prossima azione sicura. GitHub conserva lo stato operativo. Scrivervi solo nel perimetro autorizzato. Non creare registri di avanzamento paralleli.

## Ripresa

Ripartire dal primo messaggio. Confrontare il passaggio di consegne con Git, tracker e CI attuali. Controllare lavoro non committato, eventuali esecutori ancora attivi e ricevute prima di riassegnare. Se manca il passaggio, ricostruire da issue, branch, PR, SHA e prove disponibili. Un silenzio o un timeout non autorizzano un secondo invio. Se la base è cambiata ricalcolare impatto, test e decisioni da ripetere. Riprendere dal primo gate dimostrabilmente incompleto. Se una scrittura GitHub ha esito incerto, rileggerne identità, titolo, destinazione e dipendenze prima di proporre altre operazioni.

## Fine milestone

1. Confrontare criteri e prove sullo SHA finale. Rendicontare reali, fixture, parziali, progettate e assenti, inclusi tentativi falliti, costi ignoti, incidenti e lavoro umano. Deliberare avanzamento, riduzione dello scope o sospensione. Un blocco sicuro resta una mancata consegna.
2. Riesaminare **l'intera roadmap** alla luce dei risultati. Registrare nel piano solo le modifiche motivate a priorità, assunzioni, soglie e dipendenze. Aggiornare le decisioni architetturali se cambiano i confini. Mantenere M16 nel backlog salvo decisione diversa.
3. Preparare solo il backlog eseguibile della milestone immediatamente successiva. Dopo M17 verificare prima [#26](https://github.com/SteoXX/forgecrade/issues/26). Cercare duplicati anche chiusi. Per ogni vertical slice da una PR indicare obiettivo, contesto, scope ed esclusioni, riferimenti, contratti, blocchi, criteri, test, prove, rischio, complessità, AFK/HITL e lavoro indipendente. Verificare aciclicità, ownership e primo gruppo pronto. Nessuna issue più lontana.
4. Presentare un unico riepilogo delle operazioni remote proposte, inclusi aggiornamenti, chiusure, milestone e [dipendenze native](https://docs.github.com/en/rest/issues/issue-dependencies). Attendere approvazione esplicita, applicare solo il pacchetto e rileggere ID, link, stati e archi. Il consenso al tracker non autorizza lo sviluppo. Dopo M24 proporre soltanto decisioni basate sulle prove raccolte.
