@/home/stefano/.codex/RTK.md

# Istruzioni di progetto

Consulta le sezioni pertinenti della [specifica v1.1](docs/SPECIFICATION.md).
Le milestone e le istruzioni operative nell'allegato descrivono il piano di lavoro.
Avvia solo le attività richieste. Usa fixture sintetiche e tieni dati e segreti fuori da log e artefatti.
Richiedi approvazione esplicita per azioni rischiose, provider reali, push, PR, merge e deploy.

## Skill locali

Apri il relativo `SKILL.md` prima del lavoro indicato. Combina le skill quando serve.

- [$vercel-react-best-practices](.agents/skills/vercel-react-best-practices/SKILL.md) per implementare, rifattorizzare o rivedere componenti React/Vite, caricamento dati, rendering e bundle.
- [$design-taste-frontend](.agents/skills/design-taste-frontend/SKILL.md) per progettare dashboard e landing page e per la review visiva e di accessibilità delle schermate.
- [$playwright-cli](.agents/skills/playwright-cli/SKILL.md) per ispezionare il browser, acquisire screenshot e riprodurre flussi. Mantieni i test di regressione ripetibili nella repo con Playwright Test.
- [$factory-backend](.agents/skills/factory-backend/SKILL.md) per API Fastify, contratti, adapter T3 Code, approvazioni, persistenza e recupero dopo il riavvio.

Verifica i cambiamenti con i controlli disponibili e indica quelli non eseguiti.
Per aggiornare le skill segui il [registro delle fonti e delle revisioni](docs/SKILL-SOURCES.md).
