# Fonti delle skill di progetto

## Desktop Rust · 15 dicembre 2026

Le 19 guide Rust provengono da [rewrite-rs/skills](https://github.com/rewrite-rs/skills/tree/3401e9684565e101c8da6c196f66c01160f77c9a). Per origine, percorso e impronta delle singole guide già presenti nella baseline vedi [skills-lock.json](../skills-lock.json). La [licenza BSD-3-Clause](../.agents/skills/LICENSE-rewrite-rs) corrisponde alla revisione fissata. `factory-backend` e `design-taste-frontend` sono stati aggiornati per il client Rust e la verifica delle WebView. Le guide React e Playwright con i rispettivi avvisi sono nel corpus storico, fuori dal percorso attivo.

## Origini storiche

Revisione del 12 dicembre 2026. Le tre skill esterne sono adattamenti testuali in italiano. Le directory in [`.agents/skills/`](../.agents/skills/) contengono solo istruzioni e licenze. Nessuna installazione è necessaria per la rilevazione. I commit fissano le fonti consultate, senza selezionare le versioni runtime dell'applicazione.

## Vercel React Best Practices

- [`vercel-labs/agent-skills` · 18e8440f8e9eebe072fe1617bf19af957e942a97](https://github.com/vercel-labs/agent-skills/tree/18e8440f8e9eebe072fe1617bf19af957e942a97/skills/react-best-practices) → [`vercel-react-best-practices`](../legacy/skills/vercel-react-best-practices/SKILL.md). Vercel Engineering, originale di @shuding. SHA-256 del solo `SKILL.md` originale `0d00155e1626c715a89a7d006f46b388df2bbe955cf46f67ca05dce49babeec5`.
- MIT dichiarata nel [frontmatter](https://github.com/vercel-labs/agent-skills/blob/18e8440f8e9eebe072fe1617bf19af957e942a97/skills/react-best-practices/SKILL.md) e nel [README](https://github.com/vercel-labs/agent-skills/blob/18e8440f8e9eebe072fe1617bf19af957e942a97/README.md#license). Manca un file LICENSE autonomo nella revisione. Il [testo MIT locale](../legacy/skills/vercel-react-best-practices/LICENSE) riporta l'attribuzione senza ricostruire un avviso di copyright.
- Esaminati indice, metadati, README e regole selezionate. La directory upstream contiene Markdown e JSON. Gli strumenti di build separati in `packages/react-best-practices-build` usano TypeScript e tsx e possono riscrivere regole e indici. Esclusi insieme alla dipendenza `yaml` della root.
- Selezionate letture parallele, caricamento condizionale, listener, stato derivato, rendering e liste. Adattati lazy loading a Vite e deduplicazione alla cache del progetto. Esclusi framework server, rendering sul server e librerie aggiuntive degli esempi.

## Taste Skill

- Il [sito ufficiale](https://www.tasteskill.dev/) rimanda a [`Leonxlnx/taste-skill` · c8075169cd63d1430bbf492dd4ddd478ea9fa4da](https://github.com/Leonxlnx/taste-skill/blob/c8075169cd63d1430bbf492dd4ddd478ea9fa4da/skills/taste-skill/SKILL.md) → [`design-taste-frontend`](../.agents/skills/design-taste-frontend/SKILL.md). [MIT di Leonxlnx](https://github.com/Leonxlnx/taste-skill/blob/c8075169cd63d1430bbf492dd4ddd478ea9fa4da/LICENSE), [copia locale](../.agents/skills/design-taste-frontend/LICENSE). SHA-256 originale `a23a9e4e74a87e3f458d53cbff60adbc666e7a1e8633d43f9e213111e48f69b0`.
- Scelta la revisione con linee guida per dashboard e landing in un solo Markdown, priva di script, hook e manifest di dipendenze nella skill. La [variante 2.5.1 scartata](https://github.com/Leonxlnx/taste-skill/blob/952435f63acece7d2fcb4b4d3c1786c1c43603e0/skills/taste-skill/SKILL.md#L14-L19) contiene un hook `Stop` che su host compatibili invoca `gate.mjs`, oltre a procedure per browser e risorse remote. Il relativo kit è escluso.
- Ripresi gerarchia, densità, movimento, tipografia, raggruppamento e stati UI. Aggiunta review secondo [§9 della specifica](SPECIFICATION.md). Esclusi suggerimenti di installazione, asset remoti, vincoli su librerie di icone e animazioni continue.

## Microsoft Playwright CLI

- [`microsoft/playwright-cli` · 9d4d8e9a9070b2cb3438e64477b2f2674f52bce0](https://github.com/microsoft/playwright-cli/blob/9d4d8e9a9070b2cb3438e64477b2f2674f52bce0/skills/playwright-cli/SKILL.md) → [`playwright-cli`](../legacy/skills/playwright-cli/SKILL.md). [Apache-2.0 di Microsoft](https://github.com/microsoft/playwright-cli/blob/9d4d8e9a9070b2cb3438e64477b2f2674f52bce0/LICENSE), [copia locale](../legacy/skills/playwright-cli/LICENSE) con terminatori LF. Nessun NOTICE separato. SHA-256 originale `5496dc89594cae778ee7b06d96a7ad494419e1d6a7cbead885737da4840f683b`.
- La skill ufficiale è Markdown. Adattate le sezioni Quick start, Snapshots, Targeting elements, Browser Sessions, emulazione e screenshot. Esclusi riferimenti accessori, permessi shell predefiniti, installazione globale, profili personali, accesso ai cookie, codice arbitrario e upload su PR. Le regressioni restano test versionati.
- Il [manifest](https://github.com/microsoft/playwright-cli/blob/9d4d8e9a9070b2cb3438e64477b2f2674f52bce0/package.json) indica `@playwright/cli` 0.1.26, Node ≥20, `playwright` e `playwright-core` 1.66.0-alpha-2026-12-10. Il [wrapper](https://github.com/microsoft/playwright-cli/blob/9d4d8e9a9070b2cb3438e64477b2f2674f52bce0/playwright-cli.js#L60-L90) può consultare npm e scrivere una cache. `skillCheck.js` confronta le skill locali e suggerisce di reinstallarle. Usare `NO_UPDATE_NOTIFIER=1` con questo wrapper.
- Per l'uso futuro servono CLI compatibile fissato localmente nel lockfile e browser già predisposto. Verificare le opzioni della versione effettiva. Nessun binario o pacchetto incluso o eseguito durante la revisione.

## factory-backend

[`factory-backend`](../.agents/skills/factory-backend/SKILL.md) è originale del progetto. Le fonti seguenti sono documentazione di riferimento. Non sono stati importati codice, workflow o skill T3.

- Fastify [`979444f67fc5fc206d9c738e2ab6a3c65c36d56a`](https://github.com/fastify/fastify/tree/979444f67fc5fc206d9c738e2ab6a3c65c36d56a) · [MIT](https://github.com/fastify/fastify/blob/979444f67fc5fc206d9c738e2ab6a3c65c36d56a/LICENSE). [Testing](https://github.com/fastify/fastify/blob/979444f67fc5fc206d9c738e2ab6a3c65c36d56a/docs/Guides/Testing.md), [validazione e serializzazione](https://github.com/fastify/fastify/blob/979444f67fc5fc206d9c738e2ab6a3c65c36d56a/docs/Reference/Validation-and-Serialization.md), [TypeScript](https://github.com/fastify/fastify/blob/979444f67fc5fc206d9c738e2ab6a3c65c36d56a/docs/Reference/TypeScript.md).
- T3 Code [`f8b7ed0ae8bbb161f532847883a18b741c54aa1b`](https://github.com/pingdotgg/t3code/tree/f8b7ed0ae8bbb161f532847883a18b741c54aa1b) · [MIT](https://github.com/pingdotgg/t3code/blob/f8b7ed0ae8bbb161f532847883a18b741c54aa1b/LICENSE). [Workflows](https://github.com/pingdotgg/t3code/blob/f8b7ed0ae8bbb161f532847883a18b741c54aa1b/docs/user/workflows.md) per checkpoint, domande, retry e chiave di avvio. [Outside agents](https://github.com/pingdotgg/t3code/blob/f8b7ed0ae8bbb161f532847883a18b741c54aa1b/docs/user/outside-agents.md) per CLI, MCP, permessi e limiti degli eventi.
- Approvazioni, idempotenza delle scritture e riconciliazione sono requisiti di progetto da verificare su fixture. Le revisioni documentali non attestano un'integrazione collaudata.

## Aggiornamento manuale

1. Seleziona un commit completo della fonte ufficiale. Controlla l'albero Git, i tipi di file e le licenze. Leggi i singoli file di testo necessari fuori dai percorsi di discovery, confrontando i blob con l'albero del commit e calcolando SHA-256 prima degli adattamenti.
2. Esamina differenze, riferimenti, dipendenze, script, permessi, hook e destinazioni di rete. Lascia fuori ciò che non serve. In assenza di diritti di redistribuzione documenta solo fonte e configurazione. Non eseguire il contenuto upstream.
3. Aggiorna manualmente istruzioni, avvisi e registro. Verifica frontmatter, corrispondenza tra nome e cartella, link da `AGENTS.md` e presenza delle skill applicabili con scope `repo` in `skills/list` di Codex.
