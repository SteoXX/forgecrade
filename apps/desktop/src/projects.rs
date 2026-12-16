//! Native project selection, intake, verification, and the historical register.

use dioxus::prelude::*;
use forgecrade_application::{
    CheckOutcome, Command, Confirmation, IntakeRequest, IntakeRun, IntakeStatus, LocalBranch,
    Priority, Profile, ProjectEventKind, ProjectView, RunId, Snapshot, TextOperation,
    TextSelection, WorkFile,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::visual::{Badge, EmptyPanel, Glyph, Icon, IconButton, RestoreDisclosure};
use crate::{ProjectScope, Request};

pub(crate) mod workflow;

#[derive(Clone, Copy, PartialEq, Default)]
enum ProjectMode {
    #[default]
    Standard,
    Pilot(Callback<workflow::DiffRequest>),
}

impl ProjectMode {
    fn is_pilot(self) -> bool {
        matches!(self, Self::Pilot(_))
    }
}

/// Renders the shared intake and execution controls for the single verified Pilot project.
pub(crate) fn render_pilot(
    state: &Snapshot,
    send: Callback<Request>,
    healthy: bool,
    control_enabled: bool,
    read_diff: Callback<workflow::DiffRequest>,
) -> Element {
    let Some(view) = state.selected.as_ref() else {
        return rsx! {};
    };
    let branches: Vec<_> = state
        .branches
        .iter()
        .filter(|branch| {
            branch.branch.as_str() == forgecrade_pilot::BRANCH
                && branch.sha.as_str() == forgecrade_pilot::BASE
        })
        .cloned()
        .collect();
    let disabled = !healthy || branches.is_empty();
    rsx! {
        section { class: "projects", aria_label: "Progetto sintetico Pilot",
            Project {
                key: "{view.id}",
                view: view.clone(),
                branches,
                checks_available: state.checks_available,
                control_enabled,
                disabled,
                mode: ProjectMode::Pilot(read_diff),
                send,
            }
        }
    }
}

pub(crate) fn render(
    state: &Snapshot,
    send: Callback<Request>,
    healthy: bool,
    busy: bool,
    control_enabled: bool,
) -> Element {
    let selected_id = state.selected.as_ref().map(|view| view.id);

    rsx! {
        section { class: "projects", aria_label: "Progetti Git", aria_busy: busy,
            div { class: "project-grid",
                aside { class: "repo-rail", aria_label: "Repository locali",
                    div { class: "between",
                        h2 { class: "small-heading", "Repository "
                            span { class: "counter mono", "{state.projects.len()}" }
                        }
                        IconButton {
                            glyph: Glyph::Refresh,
                            label: "Rileggi progetti",
                            disabled: busy,
                            on_click: move |_| send.call(Request::global(Command::Refresh)),
                        }
                    }
                    div { class: "repo-list",
                        if state.projects.is_empty() {
                            p { class: "muted", "Nessun repository registrato." }
                        }
                        for summary in &state.projects {
                            {
                                let id = summary.id;
                                rsx! {
                                    button {
                                        key: "{id}",
                                        r#type: "button",
                                        class: "btn repo",
                                        aria_pressed: Some(id) == selected_id,
                                        disabled: !healthy,
                                        onclick: move |_| send.call(Request::global(Command::Select(id))),
                                        Icon { glyph: Glyph::Folder }
                                        span { "{summary.name}" }
                                        if Some(id) == selected_id {
                                            Icon { glyph: Glyph::Chevron }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "rail-action",
                        small { "Scegli una cartella Git locale e autorizzata. Usa un repository di prova senza remoti." }
                        button {
                            class: "btn outline", r#type: "button", disabled: !healthy,
                            onclick: move |_| async move {
                                if let Some(path) = choose_directory("Scegli la cartella Git").await {
                                    send.call(Request::global(Command::Register(path)));
                                }
                            },
                            Icon { glyph: Glyph::Plus } "Registra progetto"
                        }
                    }
                    div { class: "rail-action",
                        button {
                            class: "btn outline", r#type: "button", disabled: !healthy,
                            onclick: move |_| async move {
                                if let Some(path) = choose_directory("Scegli dove salvare il backup").await {
                                    send.call(Request::global(Command::Backup(path)));
                                }
                            },
                            Icon { glyph: Glyph::History } "Crea backup locale"
                        }
                        if let Some(digest) = &state.last_backup {
                            p { role: "status", class: "positive", "Backup verificato" }
                            ShaLine { value: digest.clone(), label: "Impronta SHA-256" }
                        }
                        Restore { send, disabled: !healthy }
                        crate::archive::ArchiveControls { disabled: !healthy }
                        if let Some(summary) = &state.last_restore {
                            p { role: "status", class: "positive", "Copia storica verificata · Progetti {summary.projects}" }
                            ShaLine { value: summary.sha256.clone(), label: "Impronta SHA-256" }
                        }
                    }
                }
                if let Some(view) = &state.selected {
                    Project {
                        key: "{view.id}",
                        view: view.clone(),
                        branches: state.branches.clone(),
                        checks_available: state.checks_available,
                        control_enabled,
                        disabled: !healthy || state.branches.is_empty(),
                        send,
                    }
                } else {
                    Welcome { send, disabled: !healthy }
                }
            }
        }
    }
}

pub(crate) async fn choose_directory(title: &str) -> Option<PathBuf> {
    let parent = dioxus::desktop::window();
    rfd::AsyncFileDialog::new()
        .set_parent(&parent.window)
        .set_title(title)
        .pick_folder()
        .await
        .map(|folder| folder.path().to_path_buf())
}

#[component]
fn Restore(send: Callback<Request>, disabled: bool) -> Element {
    let mut invalid = use_signal(|| false);
    rsx! {
        RestoreDisclosure { label: "Verifica una copia SQLite", panel_id: "sqlite-restore-panel",
            form {
                class: "form",
                onsubmit: move |event: FormEvent| async move {
                    event.prevent_default();
                    let digest = consume_field(&event, "digest");
                    if !valid_digest(&digest) {
                        invalid.set(true);
                        return;
                    }
                    let parent = dioxus::desktop::window();
                    let selected = rfd::AsyncFileDialog::new()
                        .set_parent(&parent.window)
                        .set_title("Scegli la copia SQLite da verificare")
                        .add_filter("SQLite", &["sqlite", "db"])
                        .pick_file()
                        .await;
                    if let Some(file) = selected {
                        send.call(Request::global(Command::Restore { source: file.path().to_path_buf(), digest }));
                    }
                },
                p { class: "muted", "La verifica usa una copia temporanea, poi la elimina. Il registro attivo resta invariato." }
                label {
                    "Impronta SHA-256 del backup"
                    input {
                        name: "digest", required: true, maxlength: "64",
                        pattern: crate::SHA256_PATTERN,
                        disabled, spellcheck: "false",
                        aria_invalid: invalid(),
                        oninput: move |_| invalid.set(false),
                    }
                }
                if invalid() {
                    p { class: "warning", role: "alert", "Inserisci 64 cifre esadecimali minuscole." }
                }
                button { class: "btn outline", r#type: "submit", disabled, "Verifica copia" }
            }
        }
    }
}

fn valid_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[component]
fn Welcome(send: Callback<Request>, disabled: bool) -> Element {
    rsx! {
        div { class: "project-welcome",
            div { class: "eyebrow active", Icon { glyph: Glyph::Folder } "Progetti Git · locale" }
            h2 { "Registra un progetto" }
            p { "Inizia da una cartella Git di prova con almeno un branch locale. Forgecrade legge lo SHA della base e conserva le prove nel registro locale." }
            ol {
                li {
                    Icon { glyph: Glyph::Branch }
                    div {
                        b { "Scegli una base" }
                        p { "Il commit del branch resta fissato per tutta la richiesta." }
                    }
                }
                li {
                    Icon { glyph: Glyph::Clipboard }
                    div {
                        b { "Descrivi il risultato" }
                        p { "Indica i criteri e verifica il piano prima di autorizzare il lavoro." }
                    }
                }
                li {
                    Icon { glyph: Glyph::Shield }
                    div {
                        b { "Decidi sulla consegna" }
                        p { "Controlla diff e test prima di integrare lo SHA esatto nella ref locale." }
                    }
                }
            }
            button {
                r#type: "button", class: "btn accent", disabled,
                onclick: move |_| async move {
                    if let Some(path) = choose_directory("Scegli la cartella Git").await {
                        send.call(Request::global(Command::Register(path)));
                    }
                },
                Icon { glyph: Glyph::Plus } "Scegli cartella Git"
            }
        }
    }
}

#[component]
fn Project(
    view: ProjectView,
    branches: Vec<LocalBranch>,
    checks_available: bool,
    control_enabled: bool,
    disabled: bool,
    send: Callback<Request>,
    #[props(default)] mode: ProjectMode,
) -> Element {
    let mut draft_profile = use_signal(|| None::<(Profile, Profile)>);
    let mut active_run = use_signal(|| view.runs.first().map(|run| run.id));
    let mut adding = use_signal(|| view.runs.is_empty().then_some(0usize));
    let scope = ProjectScope {
        id: view.id,
        version: view.version,
    };
    let profile = draft_profile()
        .filter(|(original, _)| *original == view.profile)
        .map(|(_, draft)| draft)
        .unwrap_or(view.profile);
    let show_intake = adding().is_some_and(|count| count >= view.runs.len());
    let run_count = view.runs.len();
    let request_limit = forgecrade_pilot::REQUESTS;
    let allow_start = !mode.is_pilot() || run_count < request_limit;
    let current = active_run()
        .and_then(|id| view.runs.iter().find(|run| run.id == id))
        .or_else(|| view.runs.first());
    let branch_available = !branches.is_empty();
    let profile_restore_panel = if mode.is_pilot() {
        "pilot-profile-restore-panel"
    } else {
        "project-profile-restore-panel"
    };

    rsx! {
        article { class: "project-main",
            div { class: "project-title between",
                div {
                    div { class: "eyebrow active", Icon { glyph: Glyph::Folder } "Repository locale" }
                    h2 { "{view.name}" }
                    if mode.is_pilot() {
                        p { class: "muted", "{run_count} / {request_limit} richieste" }
                    }
                }
                div { class: "actions",
                    if !view.runs.is_empty() {
                        label { class: "run-picker",
                            span { class: "sr-only", "Storico richieste" }
                            select {
                                aria_label: "Storico richieste",
                                value: current.map(|run| run.id.to_string()).unwrap_or_default(),
                                onchange: move |event| {
                                    if let Ok(id) = event.value().parse() {
                                        active_run.set(Some(id));
                                        adding.set(None);
                                    }
                                },
                                for run in &view.runs {
                                    option { value: "{run.id}", "{run.request.request}" }
                                }
                            }
                        }
                        button {
                            class: "btn outline", r#type: "button", disabled: disabled || !allow_start,
                            onclick: move |_| adding.set(Some(run_count)),
                            Icon { glyph: Glyph::Plus } "Nuova richiesta"
                        }
                    }
                }
            }
            section { class: "panel project-panel", aria_label: "Configurazione",
                div { class: "between",
                    h3 { Icon { glyph: Glyph::Branch } "Configurazione" }
                    Badge { label: profile_label(view.profile) }
                }
                div { class: "profile-form",
                    label {
                        "Profilo di verifica"
                        select {
                            disabled,
                            value: profile_value(profile),
                            onchange: move |event| {
                                if let Some(choice) = read_profile(&event.value())
                                    && (!mode.is_pilot() || choice != Profile::Build)
                                {
                                    draft_profile.set(Some((view.profile, choice)));
                                }
                            },
                            option { value: "intake", "Solo raccolta della richiesta" }
                            option { value: "test", "Verifica con test" }
                            if !mode.is_pilot() {
                                option { value: "build", "Verifica con build" }
                            }
                        }
                    }
                    button {
                        class: "btn outline", r#type: "button", disabled: disabled || profile == view.profile,
                        onclick: move |_| send.call(Request::project(scope, Command::Configure(profile))),
                        "Salva profilo"
                    }
                }
                if view.profile != Profile::Intake {
                    RestoreDisclosure {
                        label: "Ripristino del profilo",
                        panel_id: profile_restore_panel,
                        p { class: "muted", "Torna alla sola raccolta preservando lo storico. Le richieste ancora in attesa verranno superate." }
                        button {
                            class: "btn outline", r#type: "button", disabled,
                            onclick: move |_| send.call(Request::project(scope, Command::Reset)),
                            "Ripristina solo {view.name}"
                        }
                    }
                }
            }
            if !branch_available {
                p { class: "notice warning", role: "status",
                    "Repository in sola lettura. Ricollega la cartella Git verificata per riattivare i comandi."
                }
            } else if !checks_available {
                p { class: "notice warning", "L'isolamento richiesto per eseguire controlli locali non è disponibile. Puoi registrare e consultare le richieste." }
            }
            if show_intake && branch_available && allow_start {
                Intake {
                    branches,
                    disabled,
                    profile: view.profile,
                    on_submit: move |request| {
                        active_run.set(None);
                        send.call(Request::project(scope, Command::Start(request)));
                    },
                }
            } else if let Some(run) = current {
                Run {
                    key: "{run.id}",
                    run: run.clone(),
                    disabled,
                    checks_available,
                    control_enabled,
                    scope,
                    mode,
                    on_action: move |command| send.call(Request::project(scope, command)),
                }
            } else if !branch_available {
                EmptyPanel { title: "Nessun branch locale disponibile", text: "Verifica la cartella del repository, poi rileggi i progetti.", glyph: Glyph::Branch }
            }
            details { class: "panel project-panel audit",
                summary { "Registro del progetto · {view.audit.len()} eventi" }
                ol { class: "audit-list",
                    for entry in view.audit.iter().rev() {
                        li { key: "{entry.version}",
                            span { class: "mono muted", "{entry.version}" }
                            b { "{audit_label(entry.kind)}" }
                            if let Some(run) = entry.run {
                                code { "Richiesta {run}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Intake(
    branches: Vec<LocalBranch>,
    profile: Profile,
    disabled: bool,
    on_submit: Callback<IntakeRequest>,
) -> Element {
    let mut error = use_signal(|| None::<IntakeError>);
    let mut branch = use_signal(|| {
        branches
            .first()
            .map(|entry| entry.branch.to_string())
            .unwrap_or_default()
    });
    let selected = branches
        .iter()
        .find(|entry| entry.branch.as_str() == branch.read().as_str());
    let description = selected
        .map(|entry| entry.sha.to_string())
        .unwrap_or_default();
    let branch_options = branches.clone();
    rsx! {
        section { class: "panel project-panel",
            h3 { Icon { glyph: Glyph::Clipboard } "Nuova richiesta" }
            form {
                class: "form",
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    let fields = text_fields(&event);
                    let Some(base) = branches.iter().find(|entry| entry.branch.as_str() == field(&fields, "branch")) else {
                        error.set(Some(IntakeError::Branch));
                        return;
                    };
                    let request = field(&fields, "request");
                    let criteria = field(&fields, "criteria");
                    let question = field(&fields, "question");
                    if let Some(problem) = check_intake(request, criteria, question) {
                        error.set(Some(problem));
                        return;
                    }
                    let priority = match field(&fields, "priority") {
                        "low" => Priority::Low,
                        "high" => Priority::High,
                        _ => Priority::Normal,
                    };
                    let seconds = match field(&fields, "seconds") {
                        "5" => 5,
                        "15" => 15,
                        _ => 10,
                    };
                    error.set(None);
                    on_submit.call(IntakeRequest {
                        branch: base.branch.clone(), sha: base.sha, profile, priority, seconds,
                        request: request.to_owned(),
                        criteria: criteria.to_owned(),
                        question: question.to_owned(),
                    });
                },
                fieldset {
                    disabled,
                    div { class: "form-pair",
                        label {
                            "Branch di base"
                            select {
                                name: "branch", required: true, value: branch(),
                                aria_invalid: error() == Some(IntakeError::Branch),
                                aria_describedby: (error() == Some(IntakeError::Branch)).then_some("intake-error"),
                                onchange: move |event| { branch.set(event.value()); error.set(None); },
                                for entry in &branch_options {
                                    option { value: "{entry.branch}", "{entry.branch}" }
                                }
                            }
                        }
                        div { class: "meta-field", span { "Revisione verificata" } code { "{description}" } }
                    }
                    div { class: "form-pair",
                        label { "Richiesta originale"
                            textarea { name: "request", rows: "3", required: true, maxlength: "4000",
                                aria_invalid: error() == Some(IntakeError::Request),
                                aria_describedby: (error() == Some(IntakeError::Request)).then_some("intake-error"),
                                oninput: move |_| error.set(None),
                            }
                        }
                        label { "Criteri di accettazione"
                            textarea { name: "criteria", rows: "3", maxlength: "2000",
                                aria_invalid: error() == Some(IntakeError::Criteria),
                                aria_describedby: (error() == Some(IntakeError::Criteria)).then_some("intake-error"),
                                oninput: move |_| error.set(None),
                            }
                        }
                    }
                    div { class: "form-pair",
                        label {
                            "Priorità"
                            select {
                                name: "priority",
                                option { value: "low", "Bassa" }
                                option { value: "normal", selected: true, "Normale" }
                                option { value: "high", "Alta" }
                            }
                        }
                        label {
                            "Budget per un comando"
                            select {
                                name: "seconds",
                                option { value: "5", "5 s" }
                                option { value: "10", selected: true, "10 s" }
                                option { value: "15", "15 s" }
                            }
                        }
                    }
                    label { "Chiarimento già individuato (facoltativo)"
                        input { name: "question", maxlength: "2000",
                            aria_invalid: error() == Some(IntakeError::Question),
                            aria_describedby: (error() == Some(IntakeError::Question)).then_some("intake-error"),
                            oninput: move |_| error.set(None),
                        }
                    }
                }
                if let Some(problem) = error() {
                    p { id: "intake-error", role: "alert", class: "warning", "{problem.message()}" }
                }
                button { class: "btn accent", r#type: "submit", disabled, "Avvia richiesta" Icon { glyph: Glyph::Arrow } }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum IntakeError {
    Branch,
    Request,
    Criteria,
    Question,
}

impl IntakeError {
    const fn message(self) -> &'static str {
        match self {
            Self::Branch => "Seleziona un branch verificato.",
            Self::Request => "Inserisci una richiesta di massimo 4000 unità UTF-16.",
            Self::Criteria => "Riduci i criteri a 2000 unità UTF-16.",
            Self::Question => "Riduci il chiarimento a 2000 unità UTF-16.",
        }
    }
}

fn check_intake(request: &str, criteria: &str, question: &str) -> Option<IntakeError> {
    if request
        .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .is_empty()
        || request.encode_utf16().count() > 4000
    {
        Some(IntakeError::Request)
    } else if criteria.encode_utf16().count() > 2000 {
        Some(IntakeError::Criteria)
    } else if question.encode_utf16().count() > 2000 {
        Some(IntakeError::Question)
    } else {
        None
    }
}

#[component]
fn Run(
    run: IntakeRun,
    disabled: bool,
    checks_available: bool,
    control_enabled: bool,
    scope: ProjectScope,
    mode: ProjectMode,
    on_action: Callback<Command>,
) -> Element {
    let id = run.id;
    let (label, tone) = intake_label(run.status);
    let can_check = checks_available && run.profile != Profile::Intake;
    let request = &run.request;
    let confirmation = run
        .planning
        .as_ref()
        .and_then(|p| p.digest.map(|digest| (p.reservation.id, digest)))
        .zip(run.selection.as_ref())
        .map(|((attempt, digest), selection)| Confirmation {
            attempt,
            digest,
            selection: selection.clone(),
        });
    rsx! {
        section { class: "panel project-panel", aria_label: "Dettaglio richiesta",
            div { class: "between",
                h3 { Icon { glyph: Glyph::Clipboard } "Dettaglio richiesta" }
                Badge { label, tone }
            }
            p { class: "verbatim", "{request.request}" }
            if !run.criteria.is_empty() {
                p { class: "verbatim", b { "Criteri di accettazione · " } "{run.criteria}" }
            }
            div { class: "actions muted meta",
                span { "{run.branch} · {priority_label(run.priority)} · {run.seconds} s" }
                ShaLine { value: run.sha.to_string(), label: "Revisione di base" }
            }
            if !run.pending.is_empty() {
                p { class: "notice warning", "{run.pending}" }
            }
            if let Some(result) = run.result {
                div { class: "notice",
                    strong { "{check_label(result.outcome)}" }
                    small { " · Exit {result.exit} · {result.duration_ms} ms" }
                }
            }
            if !run.answers.is_empty() {
                details {
                    summary { "Chiarimenti · {run.answers.len()}" }
                    ul { class: "audit-list",
                        for answer in &run.answers {
                            li { key: "{answer.id}", b { "{answer.question}" } p { class: "verbatim", "{answer.answer}" } }
                        }
                    }
                }
            }
            if run.status == IntakeStatus::NeedsInput {
                form {
                    class: "form",
                    onsubmit: move |event| {
                        event.prevent_default();
                        let answer = consume_field(&event, "answer");
                        if !answer.trim().is_empty() {
                            on_action.call(Command::Clarify(id, answer));
                        }
                    },
                    label { "Chiarimento" textarea { name: "answer", required: true, maxlength: "4000", disabled } }
                    button { class: "btn outline", r#type: "submit", disabled, "Registra chiarimento" }
                }
            }
            if can_check && run.status == IntakeStatus::Ready {
                button {
                    class: "btn outline action-start", r#type: "button", disabled,
                    onclick: move |_| on_action.call(Command::Authorize(id)),
                    Icon { glyph: Glyph::Shield }
                    if run.profile == Profile::Build { "Autorizza ed esegui build" } else { "Autorizza ed esegui test" }
                }
            }
            if run.profile == Profile::Test && run.status == IntakeStatus::Ready {
                if run.planning.is_none() {
                    Suggest { disabled, run_id: id, on_action, pilot:mode.is_pilot() }
                }
                Compose { disabled, run_id: id, pilot: mode.is_pilot(), on_action }
            }
            if let Some(planning) = &run.planning {
                if let Some(issue) = planning.issue {
                    p { class: "notice warning", "{workflow::planning_issue(issue)}" }
                }
                if run.status == IntakeStatus::Planning {
                    {
                        let attempt = planning.reservation.id;
                        rsx! {
                            button { class: "btn outline action-start", r#type: "button", disabled: !control_enabled,
                                onclick: move |_| on_action.call(Command::CancelPlanner(id, attempt)),
                                "Annulla tentativo"
                            }
                        }
                    }
                }
            }
            if let Some(plan) = &run.proposal {
                if run.workflow.is_none() && run.planning.as_ref().is_some_and(|p|p.turn.is_some()) {
                    p { class:"muted", "Proposta T3. «Conferma digest e avvia» esegue il piano locale. I ruoli T3 offline richiedono un’autorizzazione separata." }
                }
                {workflow::proposal(plan, run.workflow.is_none() && checks_available && !disabled && run.status == IntakeStatus::Ready, id, confirmation, run.planning.as_ref().is_some_and(|p|p.mode==forgecrade_application::WorkMode::T3), on_action)}
            }
            if let Some(flow) = &run.workflow {
                {workflow::render(flow, id, run.sha, disabled, control_enabled, (scope.id, mode), on_action)}
            }
        }
    }
}

#[component]
fn Suggest(disabled: bool, pilot: bool, run_id: RunId, on_action: Callback<Command>) -> Element {
    let mut authorized = use_signal(|| false);
    rsx! {
        details { class: "compose",
            summary { "Suggerimento dal testo" }
            p { class: "muted", "Il peer locale legge la coppia standard di file sullo SHA della richiesta." }
            label { class: "checkbox",
                input { r#type: "checkbox", checked: authorized(), disabled, onchange: move |event| authorized.set(event.checked()) }
                "Autorizzo la lettura del modulo e del test sulla base registrata."
            }
            button {
                r#type: "button", class: "btn outline", disabled: disabled || !authorized(),
                onclick: move |_| on_action.call(Command::Suggest(run_id)),
                "Suggerisci con peer locale"
            }
            if !pilot && forgecrade_application::T3Diagnostic::SUPPORTED {
                p { class:"muted", "T3 0.1.16 esegue un solo turno di prova senza rete né credenziali su una copia isolata. Il peer sintetico propone solo la rimozione degli spazi esterni." }
                button { r#type:"button",class:"btn outline",disabled: disabled || !authorized(),
                    onclick: move |_| async move {
                        if let Some(bundle)=choose_directory("Autorizza un turno offline scegliendo il bundle T3 0.1.16").await {
                            on_action.call(Command::SuggestOffline(run_id,bundle));
                        }
                    },
                    "Scegli T3 e autorizza un turno offline"
                }
            }
        }
    }
}

#[component]
fn Compose(disabled: bool, run_id: RunId, pilot: bool, on_action: Callback<Command>) -> Element {
    rsx! {
        details { class: "compose",
            summary { "Composizione del piano · Profilo Testo" }
            form {
                class: "form",
                onsubmit: move |event| {
                    event.prevent_default();
                    let fields = text_fields(&event);
                    let space = match field(&fields, "spaces") {
                        "trim" => Some(TextOperation::Trim),
                        "spaces" => Some(TextOperation::Spaces),
                        _ => None,
                    };
                    let case = match field(&fields, "case") {
                        "lower" => Some(TextOperation::Lower),
                        "upper" => Some(TextOperation::Upper),
                        _ => None,
                    };
                    let files = match field(&fields, "files") {
                        "index" => vec![WorkFile::Index, WorkFile::IndexTest],
                        "label" if !pilot => vec![WorkFile::Label, WorkFile::LabelTest],
                        _ => vec![],
                    };
                    let selection = TextSelection {
                        operations: [space, case].into_iter().flatten().collect(),
                        files,
                        input: field(&fields, "input").to_owned(),
                        expected: field(&fields, "expected").to_owned(),
                    };
                    on_action.call(Command::Compose(run_id, selection));
                },
                fieldset {
                    disabled,
                    div { class: "form-pair",
                        label {
                            "Spazi"
                            select { name: "spaces",
                                option { value: "", "Nessuna modifica" }
                                option { value: "trim", "Rimuovi solo gli spazi esterni" }
                                option { value: "spaces", "Normalizza gli spazi" }
                            }
                        }
                        label {
                            "Lettere"
                            select { name: "case",
                                option { value: "", "Nessuna modifica" }
                                option { value: "lower", "Minuscole" }
                                option { value: "upper", "Maiuscole" }
                            }
                        }
                    }
                    label {
                        "File ammessi"
                        select { name: "files",
                            option { value: "", "Seleziona una coppia" }
                            option { value: "index", "index.mjs e index.test.mjs" }
                            if !pilot {
                                option { value: "label", "label.mjs e label.test.mjs" }
                            }
                        }
                    }
                    small { class: "muted", id: "sample-format", "Fino a 80 caratteri. Usa lettere latine, cifre, spazi e trattini." }
                    div { class: "form-pair",
                        label { "Ingresso di esempio" input { name: "input", maxlength: "80", aria_describedby: "sample-format" } }
                        label { "Risultato atteso" input { name: "expected", maxlength: "80", aria_describedby: "sample-format" } }
                    }
                }
                button { r#type: "submit", class: "btn outline", disabled, "Proponi piano" }
            }
        }
    }
}

#[component]
pub(crate) fn ShaLine(value: String, label: &'static str) -> Element {
    let mut feedback = use_signal(|| "");
    let clipboard = use_context::<crate::visual::Clipboard>();
    let action_name = format!("Copia {}", label.to_lowercase());
    rsx! {
        span { class: "sha-line",
            small { class: "sha-label", "{label}" }
            code { "{value}" }
            IconButton {
                glyph: Glyph::Copy,
                label: action_name,
                on_click: move |_| {
                    let text = value.clone();
                    let clipboard = clipboard.clone();
                    spawn(async move {
                        feedback.set(if clipboard.put(text).await { "Copiata" } else { "Copia non disponibile" });
                    });
                },
            }
            small { role: "status", "{feedback()}" }
        }
    }
}

fn text_fields(event: &FormEvent) -> BTreeMap<String, String> {
    event
        .values()
        .into_iter()
        .filter_map(|(name, value)| value.0.into_iter().next().map(|text| (name, text)))
        .collect()
}

fn consume_field(event: &FormEvent, name: &str) -> String {
    event
        .values()
        .remove(name)
        .and_then(|value| value.0.into_iter().next())
        .unwrap_or_default()
}

fn field<'a>(fields: &'a BTreeMap<String, String>, name: &str) -> &'a str {
    fields.get(name).map_or("", String::as_str)
}

const fn profile_value(profile: Profile) -> &'static str {
    match profile {
        Profile::Intake => "intake",
        Profile::Test => "test",
        Profile::Build => "build",
    }
}

fn read_profile(value: &str) -> Option<Profile> {
    match value {
        "intake" => Some(Profile::Intake),
        "test" => Some(Profile::Test),
        "build" => Some(Profile::Build),
        _ => None,
    }
}

const fn profile_label(profile: Profile) -> &'static str {
    match profile {
        Profile::Intake => "Raccolta richiesta",
        Profile::Test => "Attivo · test",
        Profile::Build => "Attivo · build",
    }
}

const fn priority_label(priority: Priority) -> &'static str {
    match priority {
        Priority::Low => "Bassa",
        Priority::Normal => "Normale",
        Priority::High => "Alta",
    }
}

const fn intake_label(status: IntakeStatus) -> (&'static str, &'static str) {
    match status {
        IntakeStatus::NeedsInput => ("Serve un chiarimento", "warning"),
        IntakeStatus::Ready => ("Pronta", "positive"),
        IntakeStatus::Checking => ("Verifica in corso", "blue"),
        IntakeStatus::Planning => ("Pianificazione in corso", "blue"),
        IntakeStatus::Passed => ("Verifica superata", "positive"),
        IntakeStatus::Failed => ("Verifica non superata", "bad"),
        IntakeStatus::Interrupted => ("Verifica interrotta", "warning"),
        IntakeStatus::Unavailable => ("Esecuzione non disponibile", "warning"),
        IntakeStatus::Superseded => ("Richiesta superata", "muted"),
        IntakeStatus::Workflow => ("Piano autorizzato", "blue"),
    }
}

const fn check_label(state: CheckOutcome) -> &'static str {
    match state {
        CheckOutcome::Passed => "Controllo base superato",
        CheckOutcome::Failed => "Controllo base non superato",
        CheckOutcome::Interrupted => "Controllo base interrotto",
        CheckOutcome::Unavailable => "Controllo base non disponibile",
    }
}

const fn audit_label(kind: ProjectEventKind) -> &'static str {
    match kind {
        ProjectEventKind::Register => "Progetto registrato",
        ProjectEventKind::Configure => "Profilo configurato",
        ProjectEventKind::Reset => "Profilo ripristinato",
        ProjectEventKind::Start => "Richiesta registrata",
        ProjectEventKind::Clarify => "Chiarimento registrato",
        ProjectEventKind::Authorize => "Controllo autorizzato",
        ProjectEventKind::Result => "Esito del controllo",
        ProjectEventKind::Compose => "Piano composto",
        ProjectEventKind::Suggest => "Pianificazione autorizzata",
        ProjectEventKind::CancelPlanner => "Pianificazione annullata",
        ProjectEventKind::Suggested => "Proposta registrata",
        ProjectEventKind::Launch => "Piano autorizzato",
        ProjectEventKind::Pause => "Piano sospeso",
        ProjectEventKind::Decide => "Decisione registrata",
        ProjectEventKind::Step => "Evento di esecuzione",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_restore_forms_render_inside_collapsed_button_disclosures() {
        fn forms() -> Element {
            use_context_provider(|| Signal::new(None::<forgecrade_application::Client>));
            use_context_provider(|| Signal::new(false));
            rsx! {
                Restore { send: Callback::new(|_| {}), disabled: false }
                crate::archive::ArchiveControls { disabled: false }
            }
        }
        let mut dom = VirtualDom::new(forms);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert_eq!(html.matches(r#"pattern="[0-9a-f]{64}""#).count(), 2);
        for (panel_id, label) in [
            ("sqlite-restore-panel", "Verifica una copia SQLite"),
            ("archive-restore-panel", "Archivio di storico e riscontri"),
        ] {
            let button = html
                .split("<button ")
                .find(|markup| markup.contains(&format!(r#"aria-controls="{panel_id}""#)))
                .unwrap_or_else(|| panic!("missing disclosure button for {panel_id}: {html}"));
            let (attributes, text) = button.split_once('>').unwrap();
            assert!(attributes.contains(r#"type="button""#), "{attributes}");
            assert!(attributes.contains("aria-expanded=false"), "{attributes}");
            assert!(text.starts_with(&format!("{label}</button>")), "{text}");
            assert!(
                html.contains(&format!(r#"<div id="{panel_id}" hidden"#)),
                "{html}"
            );
        }
    }

    #[test]
    fn backup_digest_requires_exact_lowercase_hex() {
        assert!(valid_digest(&"a0".repeat(32)));
        assert!(!valid_digest(&"AB".repeat(32)));
        assert!(!valid_digest(&"1".repeat(63)));
        assert!(!valid_digest(&"🗿".repeat(16)));
    }

    #[test]
    fn intake_limits_count_utf16_code_units() {
        assert_eq!(check_intake(&"🗿".repeat(2000), "", ""), None);
        assert_eq!(
            check_intake(&"🗿".repeat(2001), "", ""),
            Some(IntakeError::Request)
        );
        assert_eq!(
            check_intake("demo", &"é".repeat(2001), ""),
            Some(IntakeError::Criteria)
        );
        assert_eq!(
            check_intake("demo", "", &"é".repeat(2001)),
            Some(IntakeError::Question)
        );
    }

    #[test]
    fn only_known_profiles_are_exposed() {
        for profile in [Profile::Intake, Profile::Test, Profile::Build] {
            assert_eq!(read_profile(profile_value(profile)), Some(profile));
        }
        assert_eq!(read_profile("remote"), None);
    }
}
