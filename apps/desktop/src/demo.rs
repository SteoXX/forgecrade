//! Interactive, in-memory Console demo. Effects stay inside this view.

use dioxus::html::input_data::keyboard_types::Key;
use dioxus::prelude::*;
use std::rc::Rc;
use std::time::Duration;

use crate::visual::{Badge, EmptyPanel, Glyph, Icon};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Repo {
    Atlas,
    Core,
    Infra,
}

impl Repo {
    const ALL: [Self; 3] = [Self::Atlas, Self::Core, Self::Infra];

    const fn label(self) -> &'static str {
        match self {
            Self::Atlas => "atlas-web",
            Self::Core => "core-api",
            Self::Infra => "infra-kit",
        }
    }

    const fn icon(self) -> (Glyph, &'static str) {
        match self {
            Self::Atlas => (Glyph::Box, "blue"),
            Self::Core => (Glyph::Code, "positive"),
            Self::Infra => (Glyph::Boxes, "purple"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Review,
    Running,
    Queued,
    Paused,
    Done,
}

impl Status {
    const ALL: [Self; 5] = [
        Self::Review,
        Self::Running,
        Self::Queued,
        Self::Paused,
        Self::Done,
    ];

    const fn presentation(self) -> (&'static str, &'static str) {
        match self {
            Self::Review => ("Da approvare", "warning"),
            Self::Running => ("In corso", "blue"),
            Self::Queued => ("In coda", "muted"),
            Self::Paused => ("In pausa", "warning"),
            Self::Done => ("Completata", "positive"),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Run {
    id: u16,
    title: String,
    brief: String,
    repo: Repo,
    sha: &'static str,
    state: Status,
    seconds: u32,
    stage: u8,
}

fn examples() -> Vec<Run> {
    [
        (
            48,
            "Esportazione ordini in CSV",
            "Esportare le righe filtrate in CSV mantenendo le intestazioni.",
            Repo::Atlas,
            "c8f73ab",
            Status::Review,
            492,
            4,
        ),
        (
            47,
            "Rate limit per le API pubbliche",
            "Applicare una soglia di richieste per client.",
            Repo::Core,
            "85fb6dd",
            Status::Running,
            317,
            2,
        ),
        (
            46,
            "Aggiornamento token di colore",
            "Unificare i colori dei controlli nei due temi.",
            Repo::Atlas,
            "a78e91f",
            Status::Running,
            168,
            3,
        ),
        (
            45,
            "Cache delle dipendenze in CI",
            "Riutilizzare le dipendenze per lo stesso lockfile.",
            Repo::Infra,
            "f725d2c",
            Status::Queued,
            0,
            0,
        ),
        (
            44,
            "Validazione dei webhook",
            "Gestire i payload non conformi allo schema.",
            Repo::Core,
            "ee3ce98",
            Status::Queued,
            0,
            0,
        ),
        (
            43,
            "Ricerca per numero ordine",
            "Aggiungere il filtro per numero ordine.",
            Repo::Atlas,
            "cee019f",
            Status::Done,
            404,
            5,
        ),
        (
            42,
            "Report di copertura",
            "Riepilogare la copertura dei test.",
            Repo::Infra,
            "63488c1",
            Status::Done,
            623,
            5,
        ),
    ]
    .into_iter()
    .map(|(id, title, brief, repo, sha, state, seconds, stage)| Run {
        id,
        title: title.to_owned(),
        brief: brief.to_owned(),
        repo,
        sha,
        state,
        seconds,
        stage,
    })
    .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Pipeline,
    Queue,
    Reviews,
    History,
    Repo(Repo),
    Run(u16),
}

impl View {
    const fn label(self) -> &'static str {
        match self {
            Self::Pipeline => "Pipeline",
            Self::Queue => "Coda",
            Self::Reviews => "Approvazioni",
            Self::History => "Cronologia",
            Self::Repo(repo) => repo.label(),
            Self::Run(_) => "Run",
        }
    }

    fn contains(self, run: &Run) -> bool {
        match self {
            Self::Pipeline | Self::Queue => !matches!(run.state, Status::Done),
            Self::Reviews => matches!(run.state, Status::Review | Status::Paused),
            Self::History => matches!(run.state, Status::Done),
            Self::Repo(repo) => repo == run.repo,
            Self::Run(id) => id == run.id,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Sample,
    Empty,
    Offline,
    Recovering,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Popup {
    Search,
    New,
    Review,
    Scenarios,
}

const NAVIGATION: [(View, Glyph); 4] = [
    (View::Pipeline, Glyph::Workflow),
    (View::Queue, Glyph::Rows),
    (View::Reviews, Glyph::Shield),
    (View::History, Glyph::History),
];

#[component]
pub(crate) fn Demo(mut modal_active: Signal<bool>, search_request: Signal<u64>) -> Element {
    let mut runs = use_signal(examples);
    let mut selected = use_signal(|| View::Pipeline);
    let mut origin = use_signal(|| View::Pipeline);
    let mut scenario = use_signal(|| Scenario::Sample);
    let mut popup = use_signal(|| None::<Popup>);
    let mut status_filter = use_signal(|| None::<Status>);
    let mut collapsed = use_signal(|| false);
    let mut first_modal_control = use_signal(|| None::<Rc<MountedData>>);
    let mut last_modal_control = use_signal(|| None::<Rc<MountedData>>);
    let mut focus_after_close = use_signal(|| None::<Rc<MountedData>>);
    use_effect(move || {
        let open = popup().is_some();
        modal_active.set(open);
        if !open {
            // The console is focusable after the modal's inert update is rendered.
            focus(focus_after_close.write().take());
        }
    });
    let record_first = use_callback(move |event: MountedEvent| {
        let handle = event.data();
        first_modal_control.set(Some(handle.clone()));
        focus(Some(handle));
    });
    let mut notice = use_signal(|| "");
    let mut query = use_signal(String::new);
    let mut draft = use_signal(String::new);
    let mut repo = use_signal(|| Repo::Atlas);
    let mut content = use_signal(|| None::<Rc<MountedData>>);
    let mut last_trigger = use_signal(|| None::<Rc<MountedData>>);
    let mut search_trigger = use_signal(|| None::<Rc<MountedData>>);
    let mut new_trigger = use_signal(|| None::<Rc<MountedData>>);
    let mut scenario_trigger = use_signal(|| None::<Rc<MountedData>>);
    let current_view = selected();
    let data = runs.read();
    let current = match current_view {
        View::Run(id) if scenario() != Scenario::Empty => {
            data.iter().find(|run| run.id == id).cloned()
        }
        _ => None,
    };
    let show_data = scenario() != Scenario::Empty;
    let visible: Vec<&Run> = data
        .iter()
        .filter(|run| {
            show_data
                && current_view.contains(run)
                && status_filter().is_none_or(|value| run.state == value)
        })
        .collect();
    let queue = data
        .iter()
        .filter(|run| show_data && View::Queue.contains(run))
        .count();
    let reviews = data
        .iter()
        .filter(|run| show_data && View::Reviews.contains(run))
        .count();
    let featured = visible.first().copied();
    let user_query = query().to_lowercase();
    let search_matches = data.iter().filter(|run| {
        show_data
            && format!("{} {} {}", run.id, run.title, run.repo.label())
                .to_lowercase()
                .contains(&user_query)
    });

    let navigate = use_callback(move |next: View| {
        if matches!(next, View::Run(_)) && !matches!(selected(), View::Run(_)) {
            origin.set(selected());
        }
        selected.set(next);
        notice.set("");
        status_filter.set(None);
        if popup.peek().is_some() {
            focus_after_close.set(content.peek().clone());
            popup.set(None);
        } else {
            focus(content.peek().clone());
        }
    });
    let close = use_callback(move |()| {
        focus_after_close.set(last_trigger.peek().clone());
        popup.set(None);
    });
    let open = use_callback(move |kind| {
        let trigger = match kind {
            Popup::Search => search_trigger.peek().clone(),
            Popup::New => new_trigger.peek().clone(),
            Popup::Scenarios => scenario_trigger.peek().clone(),
            Popup::Review => None,
        };
        if trigger.is_some() {
            last_trigger.set(trigger);
        }
        query.set(String::new());
        if kind == Popup::New {
            draft.set(String::new());
            repo.set(Repo::Atlas);
        }
        popup.set(Some(kind));
    });

    let mut seen_search = use_signal(|| *search_request.peek());
    use_effect(move || {
        let request = search_request();
        if request != *seen_search.peek() {
            seen_search.set(request);
            open.call(Popup::Search);
        }
    });

    rsx! {
        section {
            class: "demo-region", aria_label: "Console demo",
            div {
                class: "demo-console",
                "data-collapsed": collapsed(),
                "inert": if popup().is_some() { Some("") } else { None },
                aside { class: "demo-sidebar", aria_label: "Navigazione console",
                    div { class: "eyebrow", "Area di lavoro" }
                    for (view, glyph) in NAVIGATION {
                        button {
                            key: "{view.label()}",
                            r#type: "button", aria_current: if view == current_view { Some("page") } else { None },
                            onclick: move |_| navigate.call(view),
                            Icon { glyph } "{view.label()}"
                            if view == View::Queue { span { class: "counter mono", "{queue}" } }
                            if view == View::Reviews && reviews > 0 { span { class: "counter mono", "{reviews}" } }
                        }
                    }
                    div { class: "eyebrow", "Repository" }
                    for entry in Repo::ALL {
                        {
                            let (glyph, tone) = entry.icon();
                            let view = View::Repo(entry);
                            rsx! {
                                button {
                                    key: "{entry.label()}",
                                    r#type: "button", aria_current: if view == current_view { Some("page") } else { None },
                                    onclick: move |_| navigate.call(view),
                                    span { class: tone, Icon { glyph } } "{entry.label()}"
                                }
                            }
                        }
                    }
                }
                div { class: "demo-workspace",
                    div { class: "demo-toolbar between",
                        div { class: "actions",
                            button {
                                r#type: "button", class: "btn icon-btn",
                                aria_expanded: !collapsed(), aria_label: "Mostra o nascondi barra laterale",
                                title: "Mostra o nascondi barra laterale",
                                onclick: move |_| collapsed.toggle(),
                                Icon { glyph: Glyph::Menu }
                            }
                            span { class: "muted", "Console" }
                            Icon { glyph: Glyph::Chevron }
                            b { "{current_view.label()}" }
                        }
                        div { class: "actions",
                            button {
                                r#type: "button", class: "btn outline", aria_keyshortcuts: "Control+k Meta+k",
                                onmounted: move |event: MountedEvent| search_trigger.set(Some(event.data())),
                                onclick: move |_| open.call(Popup::Search),
                                Icon { glyph: Glyph::Search } "Cerca run…" kbd { "Ctrl K" }
                            }
                            button {
                                r#type: "button", class: "btn",
                                onmounted: move |event: MountedEvent| scenario_trigger.set(Some(event.data())),
                                onclick: move |_| open.call(Popup::Scenarios),
                                Icon { glyph: Glyph::Boxes } "Dati sintetici"
                            }
                        }
                    }
                    div {
                        class: "demo-content", tabindex: "-1",
                        onmounted: move |event: MountedEvent| content.set(Some(event.data())),
                        if !notice().is_empty() { p { class: "notice positive", role: "status", "{notice()}" } }
                        match scenario() {
                            Scenario::Offline => rsx! {
                                div { class: "blank panel",
                                    Icon { glyph: Glyph::Alert }
                                    h1 { "Connessione interrotta" }
                                    p { "Errore simulato. Le decisioni precedenti restano disponibili alla ripresa." }
                                    button { r#type: "button", class: "btn accent",
                                        onclick: move |_| async move {
                                            scenario.set(Scenario::Recovering);
                                            tokio::time::sleep(Duration::from_millis(850)).await;
                                            if scenario() == Scenario::Recovering {
                                                scenario.set(Scenario::Sample);
                                                notice.set("Connessione ripristinata. Stato della demo recuperato.");
                                            }
                                        },
                                        Icon { glyph: Glyph::Refresh } "Riconnetti"
                                    }
                                }
                            },
                            Scenario::Recovering => rsx! { p { class: "panel blank", role: "status", "Ripresa in corso…" } },
                            _ => rsx! {
                                if let Some(run) = current.as_ref() {
                                    {
                                        let run_id = run.id;
                                        rsx! {
                                    Detail {
                                        key: "{run.id}", run: run.clone(),
                                        on_back: move |_| navigate.call(origin()),
                                        on_review: move |source| {
                                        last_trigger.set(source);
                                        open.call(Popup::Review);
                                    },
                                        on_resume: move |_| {
                                            change_run(runs, run_id, Status::Review);
                                            notice.set("Revisione ripresa.");
                                        },
                                    }
                                    }
                                    }
                                } else {
                                    div { class: "between",
                                        div { class: "actions",
                                            h1 { "{current_view.label()}" }
                                            span { class: "connection positive", "Locale" }
                                        }
                                        button { r#type: "button", class: "btn accent",
                                            onmounted: move |event: MountedEvent| new_trigger.set(Some(event.data())),
                                            onclick: move |_| open.call(Popup::New),
                                            Icon { glyph: Glyph::Plus } "Nuova run"
                                        }
                                    }
                                    if current_view == View::Pipeline
                                        && let Some(run) = featured
                                    {
                                        {pipeline(run, navigate)}
                                    }
                                    div { class: "between",
                                        h3 { "Run " span { class: "counter mono", "{visible.len()}" } }
                                        label {
                                            span { class: "sr-only", "Filtra per stato" }
                                            select {
                                                aria_label: "Filtra per stato",
                                                onchange: move |event| {
                                                    status_filter.set(Status::ALL.into_iter().find(|state| state.presentation().0 == event.value()));
                                                },
                                                option { value: "", "Tutti gli stati" }
                                                for state in Status::ALL {
                                                    option { value: state.presentation().0, selected: status_filter() == Some(state), "{state.presentation().0}" }
                                                }
                                            }
                                        }
                                    }
                                    if visible.is_empty() {
                                        EmptyPanel { title: "Nessuna run", text: "Non ci sono run da mostrare in questa vista.", glyph: Glyph::Inbox }
                                        if scenario() == Scenario::Empty {
                                            button { r#type: "button", class: "btn outline action-start",
                                                onclick: move |_| { runs.set(examples()); scenario.set(Scenario::Sample); },
                                                "Ripristina dati demo"
                                            }
                                        } else if status_filter().is_some() {
                                            button { r#type: "button", class: "btn outline action-start", onclick: move |_| status_filter.set(None), "Rimuovi filtro" }
                                        }
                                    } else {
                                        div { class: "panel demo-table",
                                            div { class: "demo-row demo-columns",
                                                span { "Commessa" } span { class: "repo-column", "Repository" }
                                                span { "Stato" } span { class: "time-column", "Durata" }
                                            }
                                            for run in visible {
                                                {row(run, navigate)}
                                            }
                                        }
                                    }
                                }
                            },
                        }
                    }
                }
            }
            if let Some(kind) = popup() {
                div { class: "modal-backdrop",
                    section {
                        class: "panel modal-content", role: "dialog", aria_modal: "true",
                        aria_labelledby: "demo-modal-title",
                        onkeydown: move |event: KeyboardEvent| {
                            if event.key() == Key::Escape {
                                event.prevent_default();
                                close.call(());
                            }
                        },
                        span { class: "sr-only", tabindex: "0", onfocus: move |_| focus(last_modal_control.peek().clone()) }
                        div { class: "between",
                            h2 { id: "demo-modal-title",
                                match kind {
                                    Popup::Search => "Cerca run",
                                    Popup::New => "Nuova run",
                                    Popup::Review => "Approvazione richiesta",
                                    Popup::Scenarios => "Scenari demo",
                                }
                            }
                        }
                        match kind {
                            Popup::Search => rsx! {
                                label { "ID, commessa o repository"
                                    input { value: query(), oninput: move |event| query.set(event.value()),
                                        onmounted: move |event: MountedEvent| record_first.call(event) }
                                }
                                div { class: "repo-list",
                                    for run in search_matches {
                                        {
                                            let id = run.id;
                                            rsx! {
                                                button { key: "{id}", r#type: "button", class: "btn repo",
                                                    onclick: move |_| navigate.call(View::Run(id)),
                                                    span { class: "mono muted", "#{id:03}" } "{run.title}"
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            Popup::New => rsx! {
                                form { class: "form",
                                    onsubmit: move |event| {
                                        event.prevent_default();
                                        let name = draft().trim().to_owned();
                                        let latest = runs.peek().iter().map(|item| item.id).max().unwrap_or(48);
                                        if !name.is_empty() && let Some(id) = latest.checked_add(1) {
                                            if scenario() == Scenario::Empty { runs.set(Vec::new()); }
                                            runs.write().insert(0, Run {
                                                id, brief: name.clone(), title: name, repo: repo(), sha: "a124bc2",
                                                state: Status::Queued, seconds: 0, stage: 0,
                                            });
                                            scenario.set(Scenario::Sample);
                                            navigate.call(View::Run(id));
                                        }
                                    },
                                    label { "Titolo della commessa"
                                        input { required: true, maxlength: "180", value: draft(), oninput: move |event| draft.set(event.value()),
                                            onmounted: move |event: MountedEvent| record_first.call(event) }
                                    }
                                    label { "Repository"
                                        select { value: repo().label(),
                                            onchange: move |event| {
                                                if let Some(item) = Repo::ALL.into_iter().find(|item| item.label() == event.value()) {
                                                    repo.set(item);
                                                }
                                            },
                                            for item in Repo::ALL { option { value: item.label(), "{item.label()}" } }
                                        }
                                    }
                                    button { class: "btn accent", r#type: "submit", "Aggiungi alla coda" }
                                }
                            },
                            Popup::Review => rsx! {
                                if let Some(run) = current.as_ref() {
                                    {
                                        let id = run.id;
                                        rsx! {
                                            p { "Decisione simulata · {run.repo.label()} / main · Rischio medio" }
                                            p { "Revisione " code { "{run.sha}" } }
                                            div { class: "actions",
                                                button { r#type: "button", class: "btn outline",
                                                    onmounted: move |event: MountedEvent| record_first.call(event),
                                                    onclick: move |_| {
                                                        change_run(runs, id, Status::Paused);
                                                        popup.set(None);
                                                        notice.set("Revisione sospesa.");
                                                    },
                                                    "Sospendi"
                                                }
                                                button { r#type: "button", class: "btn accent",
                                                    onclick: move |_| {
                                                        change_run(runs, id, Status::Done);
                                                        popup.set(None);
                                                        notice.set("Approvazione simulata. Nessuna modifica applicata.");
                                                    },
                                                    "Approva nella demo"
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                            Popup::Scenarios => rsx! {
                                div { class: "repo-list",
                                    button { r#type: "button", class: "btn outline",
                                        onmounted: move |event: MountedEvent| record_first.call(event),
                                        onclick: move |_| { runs.set(examples()); scenario.set(Scenario::Sample); navigate.call(View::Pipeline); },
                                        "Ripristina dati demo"
                                    }
                                    button { r#type: "button", class: "btn outline",
                                        onclick: move |_| { scenario.set(Scenario::Empty); navigate.call(View::Pipeline); },
                                        "Mostra coda vuota"
                                    }
                                    button { r#type: "button", class: "btn outline",
                                        onclick: move |_| { scenario.set(Scenario::Offline); navigate.call(View::Pipeline); },
                                        "Simula disconnessione"
                                    }
                                }
                            },
                        }
                        button {
                            class: "btn outline action-start", r#type: "button",
                            onmounted: move |event: MountedEvent| last_modal_control.set(Some(event.data())),
                            onclick: move |_| close.call(()),
                            "Chiudi"
                        }
                        span { class: "sr-only", tabindex: "0", onfocus: move |_| focus(first_modal_control.peek().clone()) }
                    }
                }
            }
        }
    }
}

fn focus(target: Option<Rc<MountedData>>) {
    if let Some(target) = target {
        spawn(async move {
            let _ = target.set_focus(true).await;
        });
    }
}

fn change_run(mut runs: Signal<Vec<Run>>, id: u16, state: Status) {
    if let Some(run) = runs.write().iter_mut().find(|item| item.id == id) {
        run.state = state;
        run.stage = if state == Status::Done { 5 } else { 4 };
    }
}

fn duration(time: u32) -> String {
    if time == 0 {
        "—".to_owned()
    } else {
        format!("{}m {:02}s", time / 60, time % 60)
    }
}

fn row(run: &Run, navigate: Callback<View>) -> Element {
    let id = run.id;
    let (label, tone) = run.state.presentation();
    let (repo_icon, repo_tone) = run.repo.icon();
    rsx! {
        button { key: "{id}", r#type: "button", class: "demo-row",
            onclick: move |_| navigate.call(View::Run(id)),
            span { class: "demo-title", span { class: "mono", "#{id:03}" } b { "{run.title}" } }
            span { class: "repo-column {repo_tone}", Icon { glyph: repo_icon } " {run.repo.label()}" }
            Badge { label, tone }
            span { class: "time-column mono", "{duration(run.seconds)}" }
            Icon { glyph: Glyph::Chevron }
        }
    }
}

fn pipeline(run: &Run, navigate: Callback<View>) -> Element {
    let stages = [
        ("Brief", "Analista", Glyph::Clipboard, 0u8),
        ("Piano", "Architetto", Glyph::Workflow, 1),
        ("Frontend", "Dev UI", Glyph::Box, 2),
        ("Backend", "Dev API", Glyph::Code, 2),
        ("Verifica", "Revisore", Glyph::Check, 3),
        ("Approvazione", "Tu", Glyph::Shield, 4),
    ];
    let (label, tone) = run.state.presentation();
    let id = run.id;
    rsx! {
        section { class: "panel demo-pipeline", aria_label: "Pipeline in evidenza",
            header { class: "between",
                div { class: "actions", span { class: "mono muted", "#{id:03}" } b { "{run.title}" } Badge { label, tone } }
                button { r#type: "button", class: "btn", onclick: move |_| navigate.call(View::Run(id)), "Dettagli" Icon { glyph: Glyph::Arrow } }
            }
            div { class: "demo-canvas",
                div { class: "demo-graph",
                    svg { class: "demo-edges", view_box: "0 0 1000 214", preserve_aspect_ratio: "none", "aria-hidden": "true",
                        path { d: "M174 107H208 M379 107C410 107 382 53 416 53 M379 107C410 107 382 160 416 160 M584 53C618 53 590 107 626 107 M584 160C618 160 590 107 626 107 M793 107H820", fill: "none", stroke: "currentColor", stroke_width: "1.5" }
                    }
                    for (index, (name, role, glyph, stage)) in stages.into_iter().enumerate() {
                        div { key: "{name}", class: "demo-node", "data-node": "{index}", "data-current": stage == run.stage,
                            Icon { glyph }
                            div { b { "{name}" } small { "{role}" } }
                            if stage <= run.stage {
                                em { role: "img", aria_label: if stage < run.stage { "Fase completata" } else { label } }
                            }
                        }
                    }
                }
                div { class: "between mono muted", span { "{run.repo.label()} / {run.sha}" } span { "{duration(run.seconds)}" } }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailTab {
    Timeline,
    Log,
    Artifacts,
}

fn phase_elapsed(run: &Run, index: usize, last_phase: usize) -> String {
    let stage = usize::from(run.stage);
    if index > stage || run.seconds == 0 {
        return "—".to_owned();
    }
    if index == 0 {
        return "0m 00s".to_owned();
    }
    let steps = stage.min(last_phase) as u64;
    let seconds = (u64::from(run.seconds) * index as u64 + steps / 2) / steps;
    duration(seconds as u32)
}

#[component]
fn Detail(
    run: Run,
    on_back: EventHandler<MouseEvent>,
    on_review: Callback<Option<Rc<MountedData>>>,
    on_resume: EventHandler<MouseEvent>,
) -> Element {
    let mut tab = use_signal(|| DetailTab::Timeline);
    let mut decision_control = use_signal(|| None::<Rc<MountedData>>);
    let status = run.state;
    let mut previous_status = use_signal(|| status);
    let focus_decision = use_callback(move |event: MountedEvent| {
        if *previous_status.peek() != status {
            previous_status.set(status);
            let target = event.data();
            spawn(async move {
                let _ = target.set_focus(true).await;
                if status == Status::Done {
                    let _ = target.scroll_to(ScrollBehavior::Instant).await;
                }
            });
        }
    });
    let (label, tone) = status.presentation();
    let (headline, explanation) = match status {
        Status::Done => (
            "Modifica approvata",
            "Approvazione simulata. Nessuna modifica applicata.",
        ),
        Status::Paused => (
            "Revisione sospesa",
            "Puoi riprendere la revisione della modifica simulata.",
        ),
        Status::Review => (
            "Approvazione richiesta",
            "Controlla la revisione prima di simulare l'integrazione.",
        ),
        _ => (
            "Nessuna decisione richiesta",
            "La decisione sarà disponibile dopo la verifica.",
        ),
    };
    let timeline = [
        ("Brief", run.brief.as_str()),
        (
            "Piano",
            "Attività suddivise tra interfaccia e logica applicativa.",
        ),
        ("Build", "Modifiche raccolte nel worktree della run."),
        ("Verifica", "Controlli della fixture superati."),
        ("Approvazione", explanation),
    ];
    let elapsed: Vec<_> = (0..timeline.len())
        .map(|index| phase_elapsed(&run, index, timeline.len() - 1))
        .collect();
    let log = timeline
        .iter()
        .zip(&elapsed)
        .take(usize::from(run.stage) + 1)
        .map(|((name, text), time)| format!("[{time}] {name} · {text}"))
        .collect::<Vec<_>>()
        .join("\n");
    let revision = format!(
        "Revisione {}\n{}\nRamo demo/{:03} → main",
        run.sha, run.title, run.id
    );
    let report = format!(
        "Fixture locale · {}\nEsito simulato: superato\n{}",
        run.repo.label(),
        run.brief
    );
    let artifacts = [
        ("brief.md", run.brief.as_str()),
        (
            "piano.md",
            "1. Interfaccia\n2. Logica applicativa\n3. Verifica del risultato",
        ),
        ("modifiche.txt", &revision),
        ("test-report.txt", &report),
        ("decisione.txt", explanation),
    ];
    rsx! {
        button { r#type: "button", class: "btn outline action-start", onclick: on_back, "Torna all'elenco" }
        div { class: "between",
            div { div { class: "eyebrow muted", "Run #{run.id:03}" } h1 { "{run.title}" } }
            Badge { label, tone }
        }
        div { class: "actions muted meta",
            Icon { glyph: Glyph::Branch } "{run.repo.label()} / demo/{run.id:03}" code { "{run.sha}" } "{duration(run.seconds)}"
        }
        div { class: "demo-detail",
            section { class: "panel", aria_label: "Viste della run",
                div { class: "fixture-tabs",
                    button { r#type: "button", aria_pressed: tab() == DetailTab::Timeline, onclick: move |_| tab.set(DetailTab::Timeline), Icon { glyph: Glyph::History } "Timeline" }
                    button { r#type: "button", aria_pressed: tab() == DetailTab::Log, onclick: move |_| tab.set(DetailTab::Log), Icon { glyph: Glyph::Terminal } "Log" }
                    button { r#type: "button", aria_pressed: tab() == DetailTab::Artifacts, onclick: move |_| tab.set(DetailTab::Artifacts), Icon { glyph: Glyph::File } "Artifact {run.stage}" }
                }
                match tab() {
                    DetailTab::Timeline => rsx! {
                        ol { class: "demo-timeline",
                            for (i, ((name, text), time)) in timeline.iter().zip(&elapsed).enumerate() {
                                li { key: "{name}", class: "between",
                                    div { b { "{name}" } p { class: "muted", if i <= usize::from(run.stage) { "{text}" } else { "In attesa di avvio." } } }
                                    div { class: "demo-phase-meta",
                                        if i < usize::from(run.stage) { span { class: "positive", Icon { glyph: Glyph::Check } } }
                                        span { class: "mono muted", "{time}" }
                                    }
                                }
                            }
                        }
                    },
                    DetailTab::Log => rsx! {
                        p { class: "mono muted", "Sessione demo / #{run.id:03}" }
                        pre { class: "evidence", "{log}" }
                    },
                    DetailTab::Artifacts => rsx! {
                        if run.stage == 0 { p { class: "muted", "Gli artifact saranno disponibili dopo il brief." } }
                        for (name, body) in artifacts.iter().take(usize::from(run.stage)) {
                            details { key: "{name}", summary { "{name}" } pre { class: "evidence", "{body}" } }
                        }
                    },
                }
            }
            aside { class: "panel demo-actions", aria_label: "Decisione",
                div { class: "active", Icon { glyph: Glyph::Shield } }
                if status == Status::Done {
                    h2 { class: "small-heading", tabindex: "-1",
                        onmounted: move |event: MountedEvent| focus_decision.call(event),
                        "{headline}"
                    }
                } else {
                    h2 { class: "small-heading", "{headline}" }
                }
                p { class: "muted", "{explanation}" }
                dl {
                    dt { "Destinazione" } dd { "{run.repo.label()} / main" }
                    dt { "Revisione" } dd { class: "mono", "{run.sha}" }
                    dt { "Rischio simulato" } dd { "Medio" }
                }
                if status == Status::Review {
                    button { r#type: "button", class: "btn accent",
                        onmounted: move |event: MountedEvent| {
                            decision_control.set(Some(event.data()));
                            focus_decision.call(event);
                        },
                        onclick: move |_| on_review.call(decision_control.peek().clone()),
                        "Esamina richiesta" Icon { glyph: Glyph::Arrow }
                    }
                }
                if status == Status::Paused {
                    button { r#type: "button", class: "btn accent",
                        onmounted: move |event: MountedEvent| focus_decision.call(event),
                        onclick: on_resume,
                        "Riprendi revisione" Icon { glyph: Glyph::Arrow }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renderable_demo() -> Element {
        let modal_active = use_signal(|| false);
        let search_request = use_signal(|| 0);
        rsx! { Demo { modal_active, search_request } }
    }

    #[test]
    fn renders_original_pipeline_and_names_controls() {
        let mut dom = VirtualDom::new(renderable_demo);
        dom.rebuild_in_place();
        let markup = dioxus_ssr::render(&dom);
        assert!(markup.contains("Pipeline in evidenza"));
        assert!(markup.contains("Esportazione ordini in CSV"));
        assert!(markup.contains("Filtra per stato"));
        assert!(markup.contains("Dati sintetici"));
        assert!(!markup.contains("http://") && !markup.contains("https://"));
    }

    #[test]
    fn timeline_uses_original_elapsed_times_after_demo_approval() {
        let runs = examples();
        let mut reviewed = runs[0].clone();
        let expected = ["0m 00s", "2m 03s", "4m 06s", "6m 09s", "8m 12s"];
        let elapsed = |run: &Run| std::array::from_fn(|index| phase_elapsed(run, index, 4));
        assert_eq!(elapsed(&reviewed), expected);
        reviewed.state = Status::Done;
        reviewed.stage = 5;
        assert_eq!(elapsed(&reviewed), expected);
        assert_eq!(elapsed(&runs[1]), ["0m 00s", "2m 39s", "5m 17s", "—", "—"]);
        assert_eq!(elapsed(&runs[3]), ["—"; 5]);
    }

    #[test]
    fn original_demo_filters_preserve_the_fixture_partition() {
        let data = examples();
        assert_eq!(
            data.iter().filter(|run| View::Queue.contains(run)).count(),
            5
        );
        assert_eq!(
            data.iter()
                .filter(|run| View::Reviews.contains(run))
                .count(),
            1
        );
        assert_eq!(
            data.iter()
                .filter(|run| View::History.contains(run))
                .count(),
            2
        );
    }
}
