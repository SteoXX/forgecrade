//! Read-only Workspace for the synthetic Atlas M1 journal.

use std::time::Duration;

use dioxus::prelude::*;
use forgecrade_application::{
    AuditEvent, AuditKind, Client, FixtureProjection, FixtureRun, FixtureStatus, FixtureTask,
};

use crate::projects::workflow::now;
use crate::visual::{Glyph, Icon};

const CSS: &str = include_str!("workspace.css");

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadState {
    Waiting,
    Loading,
    Ready,
    Unavailable,
}

impl ReadState {
    const fn label(self, cached: bool) -> &'static str {
        match (self, cached) {
            (Self::Waiting | Self::Loading, _) => "Lettura in corso…",
            (Self::Ready, _) => "Dati aggiornati",
            (Self::Unavailable, true) => "Registro non disponibile · Ultimi dati disponibili",
            (Self::Unavailable, false) => "Registro non disponibile",
        }
    }

    const fn button(self) -> &'static str {
        if matches!(self, Self::Unavailable) {
            "Riprova"
        } else {
            "Aggiorna"
        }
    }
}

#[component]
pub(crate) fn Workspace(client: Signal<Option<Client>>, visible: bool) -> Element {
    let mut snapshot = use_signal(|| None::<FixtureProjection>);
    let selection = use_signal(|| None::<String>);
    let mut phase = use_signal(|| ReadState::Waiting);
    let mut clock = use_signal(now);
    let mut wakeup = use_signal(|| None::<Task>);

    let refresh = use_callback(move |()| {
        if *phase.peek() == ReadState::Loading {
            return;
        }
        let Some(client) = client.peek().as_ref().cloned() else {
            return;
        };
        phase.set(ReadState::Loading);
        spawn(async move {
            match client.atlas_workspace().await {
                Ok(data) => {
                    // Preserve the last successful projection until a complete new
                    // one has been read and validated by the application.
                    snapshot.set(Some(data));
                    phase.set(ReadState::Ready);
                }
                Err(_) => phase.set(ReadState::Unavailable),
            }
            clock.set(now());
        });
    });

    use_effect(use_reactive!(|visible| {
        if visible && client.read().is_some() {
            refresh.call(());
        }
    }));

    use_effect(use_reactive!(|visible| {
        let old_task = *wakeup.peek();
        if let Some(task) = old_task {
            task.cancel();
        }
        wakeup.set(None);
        if !visible {
            return;
        }
        let snapshot = snapshot.read();
        let Some(at) = clock() else {
            return;
        };
        let next = snapshot.as_ref().and_then(|view| next_expiry(view, at));
        if let Some(deadline) = next {
            let delay = deadline.saturating_sub(at).clamp(1, 60_000);
            wakeup.set(Some(spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                clock.set(now());
            })));
        }
    }));

    let current_phase = phase();
    let cached = snapshot.read().is_some();
    let busy = matches!(current_phase, ReadState::Waiting | ReadState::Loading);
    let status_text = current_phase.label(cached);
    let status_tone = if current_phase == ReadState::Unavailable {
        "warning"
    } else {
        "muted"
    };
    let button = current_phase.button();
    rsx! {
        style { "{CSS}" }
        section { class: "workspace", aria_labelledby: "workspace-title",
            header { class: "workspace-intro",
                div {
                    div { class: "eyebrow active", Icon { glyph: Glyph::History } "SQLite locale · Sola lettura" }
                    h1 { id: "workspace-title", "Stato delle run" }
                    p {
                        "Progetto "
                        strong { "atlas-demo" }
                        " · Fixture sintetica"
                    }
                }
                div { class: "workspace-connection",
                    span { class: "connection {status_tone}", role: "status", aria_live: "polite", "{status_text}" }
                    button {
                        class: "btn outline", r#type: "button", aria_disabled: busy,
                        onclick: move |_| refresh.call(()),
                        Icon { glyph: Glyph::Refresh }
                        "{button}"
                    }
                }
            }
            if current_phase == ReadState::Unavailable {
                p { class: "notice warning workspace-notice", role: "alert",
                    "Impossibile leggere il registro Atlas. Riprova per verificare lo stato."
                }
            }
            if cached {
                WorkspaceHistory { snapshot, selection, at: clock() }
            } else if busy {
                section { class: "panel workspace-empty", aria_busy: "true",
                    p { "Lettura delle run registrate…" }
                }
            }
        }
    }
}

#[component]
fn WorkspaceHistory(
    snapshot: Signal<Option<FixtureProjection>>,
    mut selection: Signal<Option<String>>,
    at: Option<u64>,
) -> Element {
    let snapshot = snapshot.read();
    let Some(view) = snapshot.as_ref() else {
        return rsx! {};
    };
    let selected = selection.read();
    let Some(active) = select_run(&view.runs, selected.as_deref()) else {
        return rsx! {
            section { class: "panel workspace-empty",
                h2 { "Nessuna run registrata." }
                p { "Qui compariranno le run già registrate nella fixture Atlas. Usa Aggiorna per rileggere il registro." }
            }
        };
    };
    let entries: Vec<_> = view
        .events
        .iter()
        .filter(|event| event.run_id == active.run_id)
        .collect();
    rsx! {
        div { class: "panel workspace-board",
            section { class: "workspace-runs", aria_label: "Run della fixture",
                h2 { class: "eyebrow muted", "Run registrate · {view.runs.len()}" }
                for run in &view.runs {
                    {
                        let id = run.run_id.clone();
                        rsx! {
                            button {
                                key: "{run.run_id}",
                                r#type: "button",
                                aria_pressed: run.run_id == active.run_id,
                                aria_controls: "workspace-detail",
                                onclick: move |_| selection.set(Some(id.clone())),
                                code { class: "mono", "{run.run_id}" }
                                span { class: "workspace-run-description",
                                    b { "{task_label(run.task)}" }
                                    {run_badge(display_status(run, at))}
                                }
                            }
                        }
                    }
                }
            }
            {detail(active, &entries, at)}
        }
    }
}

fn select_run<'a>(runs: &'a [FixtureRun], selected: Option<&str>) -> Option<&'a FixtureRun> {
    selected
        .and_then(|id| runs.iter().find(|run| run.run_id == id))
        .or_else(|| runs.first())
}

fn next_expiry(view: &FixtureProjection, at: u64) -> Option<u64> {
    view.runs
        .iter()
        .filter_map(|run| run.approval.as_ref().map(|gate| gate.expires_at))
        .filter(|expires_at| *expires_at > at)
        .min()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayStatus {
    Run(FixtureStatus),
    Expired,
}

fn display_status(run: &FixtureRun, at: Option<u64>) -> DisplayStatus {
    effective_status(
        run.status,
        run.approval.as_ref().map(|gate| gate.expires_at),
        at,
    )
}

fn effective_status(
    status: FixtureStatus,
    expires_at: Option<u64>,
    at: Option<u64>,
) -> DisplayStatus {
    if expires_at
        .zip(at)
        .is_some_and(|(expiry, now)| expiry <= now)
    {
        DisplayStatus::Expired
    } else {
        DisplayStatus::Run(status)
    }
}

impl DisplayStatus {
    const fn label(self) -> &'static str {
        use FixtureStatus as S;
        match self {
            Self::Expired => "Richiesta scaduta",
            Self::Run(S::Queued) => "In coda",
            Self::Run(S::Running) => "In corso",
            Self::Run(S::Paused) => "Da riconciliare",
            Self::Run(S::AwaitingApproval) => "In attesa di decisione",
            Self::Run(S::Failed) => "Errore simulato",
            Self::Run(S::Cancelled) => "Annullata",
            Self::Run(S::Completed) => "Completata",
        }
    }

    const fn tone(self) -> &'static str {
        use FixtureStatus as S;
        match self {
            Self::Expired | Self::Run(S::Paused) => "warning",
            Self::Run(S::Running | S::AwaitingApproval) => "blue",
            Self::Run(S::Failed) => "bad",
            Self::Run(S::Completed) => "positive",
            Self::Run(S::Cancelled | S::Queued) => "muted",
        }
    }

    const fn icon(self) -> Glyph {
        use FixtureStatus as S;
        match self {
            Self::Expired | Self::Run(S::Failed | S::Paused) => Glyph::Alert,
            Self::Run(S::AwaitingApproval) => Glyph::Shield,
            Self::Run(S::Completed) => Glyph::Check,
            Self::Run(S::Queued | S::Running | S::Cancelled) => Glyph::History,
        }
    }

    const fn message(self) -> &'static str {
        use FixtureStatus as S;
        match self {
            Self::Expired => "La run resta sospesa e la CLI rifiuta decisioni tardive.",
            Self::Run(S::Queued) => "La richiesta è registrata e attende l’invio.",
            Self::Run(S::Running) => "La fixture ha preso in carico la richiesta.",
            Self::Run(S::Paused) => {
                "L’esito della scrittura è incerto. La richiesta resta sospesa per evitare un secondo invio."
            }
            Self::Run(S::AwaitingApproval) => {
                "Il risultato è pronto. La decisione si registra con forgecrade-maintenance."
            }
            Self::Run(S::Failed) => {
                "La fixture ha restituito un errore. Nessun nuovo tentativo è stato avviato."
            }
            Self::Run(S::Cancelled) => "La run è stata annullata.",
            Self::Run(S::Completed) => "Il risultato è stato approvato nel registro della fixture.",
        }
    }
}

fn run_badge(status: DisplayStatus) -> Element {
    let tone = status.tone();
    rsx! {
        span { class: "workspace-state {tone}",
            Icon { glyph: status.icon() }
            "{status.label()}"
        }
    }
}

fn detail(run: &FixtureRun, entries: &[&AuditEvent], at: Option<u64>) -> Element {
    let status = display_status(run, at);
    let sha = run.base_sha.to_string();
    let short = sha.get(..12).unwrap_or(&sha);
    rsx! {
        section { id: "workspace-detail", class: "workspace-detail", aria_labelledby: "workspace-run-title",
            div { class: "workspace-line",
                span { class: "eyebrow muted", "{run.run_id}" }
                {run_badge(status)}
            }
            h2 { id: "workspace-run-title", "{task_label(run.task)}" }
            p { "{status.message()}" }
            div { class: "workspace-revision mono",
                Icon { glyph: Glyph::Branch }
                code { title: "{sha}", aria_label: "SHA di base {sha}", "{short}" }
                span { "v{run.version}" }
            }
            div { class: "workspace-line",
                h3 { "Registro eventi" }
                span { class: "eyebrow muted", "Ora UTC" }
            }
            ol { class: "workspace-events",
                for event in entries.iter().copied() {
                    {
                        let time = utc_clock(event.at);
                        rsx! {
                            li { key: "{event.sequence}",
                                code { class: "muted", "#{event.sequence:02}" }
                                span { "{audit_label(event.kind)}" }
                                time { class: "mono muted", datetime: "{time}", "{time}" }
                            }
                        }
                    }
                }
            }
            if let Some(gate) = &run.approval {
                {
                    let time = utc_clock(gate.expires_at);
                    rsx! {
                        p { class: "workspace-expiry",
                            "Scadenza della richiesta · "
                            time { class: "mono", datetime: "{time}", "{time} UTC" }
                        }
                    }
                }
            }
        }
    }
}

const fn task_label(task: FixtureTask) -> &'static str {
    match task {
        FixtureTask::ExportOrders => "Esportazione ordini in CSV",
        FixtureTask::ThemeTokens => "Aggiornamento token di colore",
        FixtureTask::VerifyCache => "Verifica della cache CI",
    }
}

const fn audit_label(event: AuditKind) -> &'static str {
    match event {
        AuditKind::Requested => "Richiesta registrata",
        AuditKind::Dispatched => "Invio registrato",
        AuditKind::Uncertain => "Esito da riconciliare",
        AuditKind::Observed => "Stato della fixture acquisito",
        AuditKind::Approved => "Risultato approvato",
        AuditKind::Rejected => "Risultato rifiutato",
    }
}

fn utc_clock(ms: u64) -> String {
    let seconds = (ms / 1000) % 86_400;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use forgecrade_application::{AuditActor, FixtureProject};

    fn base() -> forgecrade_application::Sha {
        match "c8f73ab000000000000000000000000000000000".parse() {
            Ok(sha) => sha,
            Err(error) => panic!("invalid synthetic SHA: {error}"),
        }
    }

    fn run(id: &str, task: FixtureTask, status: FixtureStatus) -> FixtureRun {
        FixtureRun {
            project_id: FixtureProject::AtlasDemo,
            run_id: id.into(),
            base_sha: base(),
            task,
            status,
            version: 3,
            binding: None,
            approval: None,
        }
    }

    #[test]
    fn keeps_an_existing_selection_and_falls_back_when_the_run_disappears() {
        let runs = [
            run(
                "run-048",
                FixtureTask::ExportOrders,
                FixtureStatus::Completed,
            ),
            run("run-047", FixtureTask::ThemeTokens, FixtureStatus::Paused),
        ];
        assert_eq!(
            select_run(&runs, Some("run-047")).map(|run| run.run_id.as_str()),
            Some("run-047")
        );
        assert_eq!(
            select_run(&runs[..1], Some("run-047")).map(|run| run.run_id.as_str()),
            Some("run-048")
        );
        assert!(select_run(&[], Some("run-047")).is_none());
    }

    #[test]
    fn expiration_changes_at_the_exact_gate_boundary() {
        let state = FixtureStatus::AwaitingApproval;
        assert_eq!(
            effective_status(state, Some(250), Some(249)),
            DisplayStatus::Run(state)
        );
        assert_eq!(
            effective_status(state, Some(250), Some(250)),
            DisplayStatus::Expired
        );
        assert_eq!(
            effective_status(state, Some(250), None),
            DisplayStatus::Run(state)
        );
        assert_eq!(utc_clock(86_400_000), "00:00:00");
        assert_eq!(utc_clock(86_399_000), "23:59:59");
    }

    #[test]
    fn a_failed_refresh_retains_the_last_available_view_label() {
        assert_eq!(ReadState::Unavailable.button(), "Riprova");
        assert!(
            ReadState::Unavailable
                .label(true)
                .contains("Ultimi dati disponibili")
        );
        assert!(
            !ReadState::Unavailable
                .label(false)
                .contains("Ultimi dati disponibili")
        );
    }

    #[test]
    fn renders_read_only_details_and_the_audit_as_an_ordered_timeline() {
        fn example() -> Element {
            let selected = run("run-047", FixtureTask::ThemeTokens, FixtureStatus::Paused);
            let entry = AuditEvent {
                sequence: 4,
                project_id: FixtureProject::AtlasDemo,
                run_id: "run-047".into(),
                version: 3,
                at: 72_010_000,
                kind: AuditKind::Uncertain,
                status: FixtureStatus::Paused,
                base_sha: selected.base_sha,
                actor: AuditActor::Fixture,
                approval_id: None,
            };
            detail(&selected, &[&entry], Some(72_020_000))
        }
        let mut dom = VirtualDom::new(example);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("Aggiornamento token di colore"));
        assert!(html.contains("evitare un secondo invio"));
        assert!(html.contains("Esito da riconciliare"));
        assert!(html.contains("#04"));
        assert!(html.contains("20:00:10"));
        assert!(html.contains("workspace-run-title"));
        assert!(!html.contains("<button"));
    }
}
