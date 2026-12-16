# Fixture Minutes

Il profilo Rust mantiene il brief, i due file, il comando di test e la ref
privata di M6. La registrazione conserva la modifica intenzionale alla bozza
nel repository originale. Il peer sintetico scrive solo nei file autorizzati
in un worktree separato. QA osserva il candidato con il runner isolato e
l'oracolo Rust verifica tutti i 6.000 risultati. Un secondo checkout legato
allo stesso SHA conserva la prova usata per la review. I test del candidato
devono anche fallire con un'asserzione sulla base prima che si possa decidere.

Il journal locale salva l'avvio prima delle modifiche, poi prove e decisione.
I gate durano quindici minuti a partire dal completamento della verifica. La
consegna verifica l'esatto candidato, i checkout, l'indice, la scadenza e una
sola ref privata. La riapertura conferma ref, reflog e oggetti Git. Un intento
senza prove resta sospeso. Un'approvazione consumata senza ref confermata
resta incerta e si può osservare senza ripetere l'effetto.

## Compatibilità

Il peer e la review del nuovo profilo sono deterministici. Nessun provider
esterno è avviato da questo crate. La consultazione dei file JSON storici resta osservativa.
Su Linux, con i controlli isolati disponibili e un gate ancora valido, scegli
**Riassocia il progetto originale**. ForgeCrade ricontrolla identità del repository,
base, draft, worktree dei due ruoli, turni e ricevute. La riassociazione vale
per la sola sessione e richiede una decisione separata. Alla riapertura una
decisione identica già registrata restituisce lo stato verificato, senza
pubblicare una seconda volta. Le copie ripristinate rimangono inattive.
Una modifica delle prove ritira il gate, mantenendo visibile il diff. Le consegne storiche con decisione verificabile sono
confermate soltanto con la stessa associazione fra ref, reflog e oggetti.
Le ricevute discordanti rimangono incerte. Il runner JavaScript è richiesto
solo per eseguire il codice del repository di prova. Senza la sandbox Linux
le operazioni di verifica e consegna risultano indisponibili.

## Verifiche

`cargo test -p forgecrade-minutes --locked` copre registrazione durevole,
ownership esclusiva, arresto prima dell'invio e riapertura senza reinvio.
`cargo test -p forgecrade-minutes --locked -- --ignored` richiede il runner
Linux e verifica il flusso di approvazione, la perdita o il drift delle prove
dopo riavvio e la conferma in sola lettura di un registro legacy sintetico.
La prova `original_legacy_gate_requires_explicit_binding_and_unchanged_trees`
controlla la riassociazione, la deriva e il replay della decisione.
