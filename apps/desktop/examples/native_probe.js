// Fixed predicates only. No project data leaves the test window.
const seen = new Set()
function report(stage) {
    if (!seen.has(stage)) {
        seen.add(stage)
        dioxus.send(stage)
    }
}
const visible = el => el && el.getClientRects().length > 0
const button = label => [...document.querySelectorAll('button')].find(el => visible(el) && el.textContent.includes(label))
const contains = (role, label) => [...document.querySelectorAll('[role="'+role+'"]')].find(el => visible(el) && el.textContent.includes(label))
setInterval(() => {
    if (/*stock*/false) {
        for (const [label,stage] of [['T3 Code','stock-tab'],['Prepara Codex','stock-choose'],['Autorizza verifica Codex','stock-consent']]) {
            const target = button(label)
            if (target && !target.disabled && !seen.has(stage)) {
                target.focus()
                if (document.activeElement===target) report(stage)
                return
            }
        }
        if (contains('status','Controllo dei file')) report('stock-preparing')
        if (contains('alert','Verifica Codex')) report('stock-error')
        if (seen.has('stock-consent') && button('Prepara Codex') && !contains('status','Codex verificato')) report('stock-discarded')
        if (contains('status','Codex verificato e arrestato · 0 turni')) report('stock-ready')
        return
    }
    if (/*catalog*/false) {
        const ready = (el,stage) => {
            if (el && !el.disabled && !seen.has(stage)) {
                el.focus()
                if (document.activeElement===el) report(stage)
            }
        }
        const field=(name,value)=>{
            const el = document.querySelector('[name="'+name+'"]')
            el.value=value
            el.dispatchEvent(new Event('input',{bubbles:true}))
            el.dispatchEvent(new Event('change',{bubbles:true}))
        }
        ready(button('Scegli cartella Git'),'register-library')
        const profile=document.querySelector('.profile-form select')
        if (profile && !profile.disabled && !seen.has('save-library')) {
            if (profile.value!=='test') {
                profile.value='test'
                profile.dispatchEvent(new Event('change',{bubbles:true}))
            }
            ready(button('Salva profilo'),'save-library')
        }
        if (seen.has('save-library') && profile && !profile.disabled && button('Salva profilo')?.disabled && button('Avvia richiesta') && !seen.has('start-library')) {
            field('request','Uniforma le etichette del catalogo per API e UI.')
            field('criteria','Togli solo gli spazi esterni e converti in maiuscolo, mantenendo gli spazi interni. Aggiungi test di regressione.')
            field('seconds','15')
            ready(button('Avvia richiesta'),'start-library')
        }
        const spaces=document.querySelector('select[name=spaces]')
        if (spaces && !seen.has('compose-library')) {
            spaces.closest('details').open=true
            field('spaces','trim')
            field('case','upper')
            field('files','index')
            field('input','  Città  Blu  ')
            field('expected','CITTÀ  BLU')
            ready(button('Proponi piano'),'compose-library')
        }
        ready(document.querySelector('.workflow-section .action-start'),'launch-library')
    }
    const minutesStart=button('Avvia Minutes T3 offline')
    if (minutesStart && !minutesStart.disabled && !seen.has('authorize-minutes')) {
        minutesStart.focus()
        if (document.activeElement===minutesStart) report('authorize-minutes')
    }
    const authorizeInvoice=button('Avvia Invoice T3 offline')
    if (authorizeInvoice && !authorizeInvoice.disabled && !seen.has('authorize-invoice')) {
        authorizeInvoice.focus()
        report('authorize-invoice')
    }
    const invoiceApprove=button('Approva integrazione')
    if (invoiceApprove && document.body.textContent.includes('Invoice Toy / T3')) {
        if (!seen.has('invoice-ready')) {
            button('Diff e test').focus()
            report('invoice-ready')
        }
        if (!invoiceApprove.disabled && !seen.has('invoice-confirm')) {
            invoiceApprove.focus()
            report('invoice-confirm')
        }
    }
    const queue = button('Inbox ')
    if (/*inbox*/false && queue) {
        if (queue.textContent.includes('Inbox 1') && queue.getAttribute('aria-pressed') !== 'true') queue.click()
        const row = document.querySelector('.fixture-row')
        if (queue.getAttribute('aria-pressed') === 'true' && row && !seen.has('row')) {
            row.focus()
            if (document.activeElement === row) report('row')
        }
        if (seen.has('row') && !row && queue.textContent.includes('Inbox 0')) {
            const active=document.activeElement
            if (active===queue) report('returned')
            if (active?.textContent.includes('Coda 2') && active.tagName==='BUTTON') report('outside')
            if (seen.has('returned') && active!==queue && active!==document.body) report('advanced')
        }
    }
    if (contains('status','Piano T3 in sola lettura') && visible(document.querySelector('.gate-summary')) &&
        !button('Approva integrazione') && !button('Rifiuta integrazione') && !button('Riprendi piano') && !button('Annulla piano') && !button('Sospendi piano') &&
        !button('Riconcilia piano') && !button('Verifica consegna')) report('historical')
    const resume=button('Riprendi piano')
    if (resume && !resume.disabled && !seen.has('resume-invoice')) {
        resume.focus()
        report('resume-invoice')
    }
    const modules=document.querySelector('.plan-list')
    const stop=button('Annulla piano')
    if (visible(modules) && (modules.innerText.includes('Prenotato · tentativo 1') || (seen.has('resume-invoice') && modules.innerText.includes('Prenotato · tentativo 2'))) && stop && !stop.disabled && !seen.has('reserved')) {
        stop.focus()
        report('reserved')
    }
    if (modules?.innerText.includes('Annullamento in corso · tentativo 1')) report('cancelling')
    if (modules?.innerText.includes('Annullato · tentativo 1') && !stop) report('revoked')
    if (document.body.innerText.includes('Quota esaurita.')) report('quota')
    if (document.body.innerText.includes('Limite di frequenza raggiunto.')) report('limited')
    if (document.body.innerText.includes('Tentativo annullato.')) report('cancelled')
    const cancel = button('Annulla tentativo')
    if (cancel && !cancel.disabled && !seen.has('cancel')) {
        cancel.focus()
        report('cancel')
    }
    if (/*restore*/false) {
        const panel = document.querySelector('#archive-restore-panel')
        if (panel?.hidden && !seen.has('open')) {
            seen.add('open')
            document.querySelector('[aria-controls="archive-restore-panel"]').click()
        }
        const capture = button('Crea archivio storico')
        if (capture && !capture.disabled && !seen.has('archive')) {
            capture.focus()
            report('archive')
        }
        const digest = panel?.querySelector('.sha-line code')?.textContent
        const input = panel?.querySelector('[name="history-digest"]')
        if (digest && /^[a-f0-9]{64}$/.test(digest) && input && !seen.has('restore')) {
            input.value = digest
            input.dispatchEvent(new Event('input',{bubbles:true}))
            button('Ripristina archivio separatamente').focus()
            report('restore')
        }
        if (contains('status','Nessuna sessione riavviata')) report('restored')
    }
    const atlas = button('Approva risultato')
    const refresh = document.querySelector('[aria-label="Rileggi task"]')
    const atlasHeading=document.querySelector('[aria-label="Task Atlas"] h1')
    if (atlasHeading && document.activeElement===atlasHeading) report('atlas-title')
    if (seen.has('atlas-title') && atlas) report('atlas-ready')
    if (seen.has('atlas-title') && refresh && document.activeElement===refresh) report('atlas-next')
    if (seen.has('atlas-title') && atlas && document.activeElement===atlas) report('atlas-approve')
    if (seen.has('atlas-title') && button('Rifiuta risultato')===document.activeElement) report('atlas-reject')
    const outcome=contains('status','Risultato approvato') || contains('status','Risultato rifiutato')
    if (outcome && document.activeElement===outcome) report('atlas-outcome')
    if (!seen.has('row') && atlas && !atlas.disabled && !seen.has('review')) {
        atlas.focus()
        if (document.activeElement === atlas) report('review')
    }
    const notice = contains('status','Approvazione scaduta')
    if (visible(document.querySelector('pre.diff.evidence')) && notice && !atlas) {
        if (document.activeElement === notice) report('expired')
        if (refresh && document.activeElement === refresh) report('outside')
        if (seen.has('expired') && document.activeElement !== notice && document.activeElement !== document.body) report('advanced')
    }
    if (/*consent*/false) {
        const panel = [...document.querySelectorAll('details.compose')].find(el => visible(el) && el.textContent.includes('Scegli T3'))
        if (panel) {
            panel.open = true
            const consent = panel.querySelector('input[type=checkbox]')
            const choose = button('Scegli T3')
            if (consent && !consent.checked && choose?.disabled && !seen.has('consent')) {
                consent.focus()
                if (document.activeElement===consent) report('consent')
            }
            if (consent?.checked && choose && !choose.disabled && !seen.has('choose')) {
                choose.focus()
                if (document.activeElement===choose) report('choose')
            }
        }
    }
    const proposal = button('Conferma digest e avvia')
    if (proposal && !proposal.disabled && document.body.innerText.includes('Proposta T3.') && !seen.has('proposed')) {
        proposal.focus()
        if (document.activeElement === proposal) report('proposed')
    }
    const diff = button('Diff del candidato')
    if (diff && !seen.has('diff')) {
        seen.add('diff')
        diff.click()
    }
    const integrate = button('Integra nella ref locale')
    if (integrate && !integrate.disabled && !seen.has('review')) {
        integrate.focus()
        report('review')
    }
    if (integrate?.disabled && contains('status','Worktree storico') && visible(document.querySelector('.candidate details[open]'))) report('historical')
    if (contains('alert','Esito da riconciliare')) report('uncertain')
    const retry = button('Recupera conferma')
    if (retry && !seen.has('retry')) {
        retry.focus()
        report('retry')
    }
    if (!retry && seen.has('retry') && !contains('alert','Conferma mancante')) report('settled')
    if (seen.has('retry') && !integrate && !diff && !retry && !document.body.innerText.includes('Operazione in corso') && document.body.innerText.includes('Consegnato nella ref locale')) report('recovered')
    const evidence = [...document.querySelectorAll('details')].find(el => visible(el) && el.textContent.includes('Diff del modulo e del test'))
    if (evidence?.open && !button('Approva consegna locale')) {
        const expired = contains('status','Approvazione scaduta')
        const withdrawn = contains('status','Approvazione sospesa')
        const active = document.activeElement
        if (expired && active === expired) report('expired')
        if (withdrawn && active === withdrawn) report('withdrawn')
        if ((expired || withdrawn) && active === evidence.querySelector('summary')) report('outside')
        if (seen.has('expired') && active !== expired && active !== document.body) report('advanced')
    }
}, 75)
