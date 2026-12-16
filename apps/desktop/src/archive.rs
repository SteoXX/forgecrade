//! Observational archive with explicit maintenance of the original Atlas synthetic runs and durable audit events.

use dioxus::prelude::*;
use forgecrade_application::{AuditKind, Client, FixtureProjection, FixtureStatus, FixtureTask};
use std::time::Duration;

use crate::projects::{ShaLine, workflow::now};
use crate::visual::{Badge, Glyph, Icon, IconButton, RestoreDisclosure};

#[derive(Clone, Copy)]
enum Action {
    Read,
    Seed,
    Reconcile,
}

#[component]
pub(crate) fn Archive(client: Signal<Option<Client>>) -> Element {
    let snapshot = use_signal(|| None::<FixtureProjection>);
    let mut selection = use_signal(|| None::<String>);
    let problem = use_signal(|| None::<String>);
    let mut loading = use_signal(|| true);
    let mut clock = use_signal(now);
    let refresh = use_callback(move |action: Action| {
        let handle = client.peek().clone();
        if let Some(handle) = handle {
            loading.set(true);
            spawn(refresh_archive(handle, snapshot, problem, loading, action));
        }
    });
    let _ = use_future(move || async move {
        loop {
            let handle = client.peek().clone();
            if let Some(handle) = handle {
                refresh_archive(handle, snapshot, problem, loading, Action::Read).await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let _ = use_future(move || async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            clock.set(now());
        }
    });
    let archive_data = snapshot.read();
    let active = selection.read();
    let current = archive_data.as_ref().and_then(|view| {
        view.runs
            .iter()
            .find(|run| Some(run.run_id.as_str()) == active.as_deref())
            .or_else(|| view.runs.first())
    });
    let state_text = if loading() {
        "Apertura del registro…"
    } else if problem.read().is_some() {
        "Lettura da verificare"
    } else {
        "Dati aggiornati"
    };
    rsx! {
        section { class: "fixture archive", aria_label: "Archivio fixture",
            div { class: "between",
                div {
                    div { class: "eyebrow active", Icon { glyph: Glyph::History } "Fixture sintetica · Registro Atlas" }
                    h1 { "Stato delle run" }
                }
                div { class: "actions",
                    span { class: "connection muted", role: "status", "{state_text}" }
                    IconButton { glyph: Glyph::Refresh, label: "Aggiorna", disabled: loading(), on_click: move |_| refresh.call(Action::Read) }
                }
            }
            if let Some(message) = problem.read().as_ref() {
                p { role: "alert", class: "notice warning", "{message}" }
            }
            if let Some(view) = archive_data.as_ref() {
                if view.runs.is_empty() {
                    button { class: "btn outline", r#type: "button", disabled: loading(),
                        onclick: move |_| refresh.call(Action::Seed), "Inizializza fixture Atlas"
                    }
                } else if view.runs.iter().any(|r| matches!(r.status, FixtureStatus::Paused | FixtureStatus::Running)) {
                    button { class: "btn outline", r#type: "button", disabled: loading(),
                        onclick: move |_| refresh.call(Action::Reconcile), "Riconcilia ricevute esistenti"
                    }
                }
                div { class: "panel fixture-board",
                    aside { aria_label: "Run della fixture",
                        div { class: "eyebrow muted", "Run registrate · {view.runs.len()}" }
                        for run in &view.runs {
                            {
                                let key = run.run_id.clone();
                                let pressed = current.is_some_and(|selected| selected.run_id == key);
                                let label = state_label(run.status).0;
                                rsx! {
                                    button {
                                        key: "{run.run_id}", class: "fixture-row", r#type: "button", aria_pressed: pressed,
                                        onclick: move |_| selection.set(Some(key.clone())),
                                        span { class: "mono active", "{run.run_id}" }
                                        b { "{task_label(run.task)}" }
                                        small { class: "muted", "{label}" }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "fixture-inspector",
                        if let Some(run) = current {
                            {
                                let (label, tone) = state_label(run.status);
                                let expired = run.approval.as_ref().is_some_and(|gate| clock().is_some_and(|time| time >= gate.expires_at));
                                rsx! {
                                    div { class: "between",
                                        h2 { "{task_label(run.task)}" }
                                        Badge { label, tone }
                                    }
                                    ShaLine { value: run.base_sha.to_string(), label: "Base" }
                                    if run.status == FixtureStatus::Paused {
                                        p { class: "notice warning", "L'esito resta in verifica per evitare un secondo invio senza riscontro." }
                                    }
                                    if let Some(gate) = &run.approval {
                                        div { class: "gate-summary",
                                            Icon { glyph: Glyph::Shield }
                                            strong { if expired { "Richiesta scaduta" } else { "In attesa di decisione" } }
                                            p { class: "muted", "Richiesta {gate.id} · Audit locale" }
                                        }
                                    }
                                    h3 { "Registro eventi" }
                                    ol { class: "audit-list",
                                        for event in view.events.iter().filter(|event| event.run_id == run.run_id) {
                                            li { key: "{event.sequence}",
                                                code { "#{event.sequence}" }
                                                b { "{audit_label(event.kind)}" }
                                                span { class: "muted", "{state_label(event.status).0}" }
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            p { class: "muted", "Nessuna run registrata." }
                        }
                    }
                }
            }
        }
    }
}

async fn refresh_archive(
    client: Client,
    mut snapshot: Signal<Option<FixtureProjection>>,
    mut problem: Signal<Option<String>>,
    mut loading: Signal<bool>,
    action: Action,
) {
    let result = match action {
        Action::Read => client.atlas_workspace().await,
        Action::Seed => client.atlas().await,
        Action::Reconcile => client.atlas_reconcile().await,
    };
    match result {
        Ok(value) => {
            snapshot.set(Some(value));
            problem.set(None);
        }
        Err(error) => problem.set(Some(error.to_string())),
    }
    loading.set(false);
}

const fn task_label(task: FixtureTask) -> &'static str {
    match task {
        FixtureTask::ExportOrders => "Esportazione ordini in CSV",
        FixtureTask::ThemeTokens => "Aggiornamento token di colore",
        FixtureTask::VerifyCache => "Cache delle dipendenze in CI",
    }
}

const fn state_label(state: FixtureStatus) -> (&'static str, &'static str) {
    match state {
        FixtureStatus::Queued => ("In coda", "muted"),
        FixtureStatus::Running => ("In corso", "blue"),
        FixtureStatus::Paused => ("Esito da riconciliare", "warning"),
        FixtureStatus::AwaitingApproval => ("In attesa di decisione", "warning"),
        FixtureStatus::Completed => ("Completata", "positive"),
        FixtureStatus::Cancelled => ("Annullata", "muted"),
        FixtureStatus::Failed => ("Fallita", "bad"),
    }
}

const fn audit_label(event: AuditKind) -> &'static str {
    match event {
        AuditKind::Requested => "Richiesta ricevuta",
        AuditKind::Dispatched => "Esecuzione registrata",
        AuditKind::Uncertain => "Esito incerto",
        AuditKind::Observed => "Riscontro verificato",
        AuditKind::Approved => "Decisione approvata",
        AuditKind::Rejected => "Decisione rifiutata",
    }
}

#[component]
pub(crate) fn ArchiveControls(disabled: bool) -> Element {
    use forgecrade_application::{Digest, RestoreReport, SnapshotSummary};

    let client = use_context::<Signal<Option<Client>>>();
    let mut working = use_context::<Signal<bool>>();
    let mut backup = use_signal(|| None::<SnapshotSummary>);
    let mut restored = use_signal(|| None::<RestoreReport>);
    let mut failure = use_signal(|| None::<String>);
    let mut digest = use_signal(String::new);
    let busy = working();
    rsx! {
        RestoreDisclosure { label: "Archivio di storico e riscontri", panel_id: "archive-restore-panel",
            form {
                class: "form",
                onsubmit: move |event| {
                    event.prevent_default();
                    let Ok(hash) = digest().parse::<Digest>() else {
                        failure.set(Some("Verifica l'impronta SHA-256 dell'archivio.".to_owned()));
                        return;
                    };
                    if let Some(client) = client.peek().clone() {
                        if *working.peek() { return; }
                        working.set(true);
                        failure.set(None);
                        restored.set(None);
                        spawn(async move {
                            match client.archive_restore(hash).await {
                                Ok(result) => restored.set(Some(result)),
                                Err(error) => failure.set(Some(error.to_string())),
                            }
                            working.set(false);
                        });
                    }
                },
                p { class: "muted", "Conserva i journal e i riscontri disponibili, inclusi i repository delle fixture compatibili." }
                button {
                    class: "btn outline", r#type: "button", disabled: disabled || busy,
                    onclick: move |_| {
                        if let Some(client) = client.peek().clone() {
                            if *working.peek() { return; }
                            working.set(true);
                            failure.set(None);
                            backup.set(None);
                            spawn(async move {
                                match client.archive_capture().await {
                                    Ok(result) => backup.set(Some(result)),
                                    Err(error) => failure.set(Some(error.to_string())),
                                }
                                working.set(false);
                            });
                        }
                    },
                    "Crea archivio storico"
                }
                if let Some(result) = backup.read().as_ref() {
                    p { class: "positive", role: "status", "Archivio v{result.version} verificato · Repository {result.repositories}" }
                    ShaLine { value: result.digest.to_string(), label: "Impronta SHA-256 dell'archivio" }
                }
                label {
                    "Impronta SHA-256 dell'archivio"
                    input {
                        name: "history-digest", required: true,
                        pattern: crate::SHA256_PATTERN, maxlength: "64",
                        disabled: disabled || busy, spellcheck: "false",
                        value: digest(),
                        oninput: move |event| digest.set(event.value()),
                    }
                }
                button { class: "btn outline", r#type: "submit", disabled: disabled || busy, "Ripristina archivio separatamente" }
                if busy { p { role: "status", "Verifica dell'archivio…" } }
                if let Some(message) = failure.read().as_ref() {
                    p { role: "alert", class: "notice warning", "{message}" }
                }
                if let Some(result) = restored.read().as_ref() {
                    div { role: "status",
                        b { "Copia storica verificata" }
                        p { "Progetti {result.projects} · Repository {result.repositories} · Ricevute {result.receipts}" }
                        p { "Da verificare manualmente {result.unresolved}. Nessuna sessione riavviata." }
                        code { "restored/{result.folder}" }
                    }
                }
            }
        }
    }
}
