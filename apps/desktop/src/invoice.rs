//! Invoice profile with a separate durable synthetic journal.

use dioxus::prelude::*;
use forgecrade_application::invoice::{
    Approval, AuditEntry, Choice, Control, ControlAction, Decision, Destination, EventKind, Module,
    Plan, Scenario, Status,
};
use forgecrade_application::{AppError, Client, InvoiceActivity};
use std::time::Duration;

use crate::projects::{
    ShaLine,
    workflow::{confirm, now},
};
use crate::visual::{Badge, Glyph, Icon, IconButton};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Plan,
    Review,
    Log,
}

#[derive(Clone)]
enum Action {
    Read,
    Reconcile,
    Run(Scenario),
    Offline(std::path::PathBuf),
    Control(Control),
    Decide(Box<Decision>),
}

#[derive(Clone, Copy)]
enum Ticket {
    Read(u64),
    Mutation(u64),
}

impl Ticket {
    fn current(self, reads: u64, mutations: u64) -> bool {
        match self {
            Self::Read(epoch) => epoch == reads,
            Self::Mutation(epoch) => epoch == mutations,
        }
    }
}

#[component]
pub(crate) fn Invoice(
    client: Signal<Option<Client>>,
    working: Signal<bool>,
    control_pending: Signal<bool>,
    open_atlas: EventHandler<()>,
) -> Element {
    let mut plan = use_signal(|| None::<Plan>);
    let mut scenario = use_signal(Scenario::default);
    let mut tab = use_signal(|| Tab::Plan);
    let mut activity = use_signal(|| InvoiceActivity::Idle);
    let mut failure = use_signal(|| None::<String>);
    let mut loading = use_signal(|| true);
    let mut revision = use_signal(|| 0u64);
    let mut reads = use_signal(|| 0u64);
    let mut time = use_signal(now);
    let mut inbox = use_signal(|| false);
    let mut atlas = use_signal(|| None::<(&'static str, Option<u64>)>);
    let _ = use_future(move || async move {
        loop {
            let handle = client.peek().clone();
            if let Some(handle) = handle {
                let latest = handle.task_snapshot().await.ok().map(|state| {
                    let last = state.events.last().map(|event| &event.transition);
                    let label = last.map_or("Da registrare", |event| crate::task::label(event).0);
                    let expiry = match last {
                        Some(forgecrade_application::TaskTransition::AwaitingApproval {
                            gate,
                            ..
                        }) => Some(gate.expires_at),
                        _ => None,
                    };
                    (label, expiry)
                });
                if latest != *atlas.peek() {
                    atlas.set(latest);
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let submit = use_callback(move |action: Action| {
        let handle = client.peek().clone();
        let Some(handle) = handle else {
            failure.set(Some(
                "Apri il registro locale per usare la fixture.".to_owned(),
            ));
            return;
        };
        let concurrent = matches!(
            action,
            Action::Read | Action::Reconcile | Action::Control(_)
        );
        if (concurrent && *control_pending.peek()) || (!concurrent && *working.peek()) {
            return;
        }
        let reading = matches!(action, Action::Read);
        if !reading {
            revision += 1;
        }
        reads += 1;
        let ticket = if reading {
            Ticket::Read(*reads.peek())
        } else {
            Ticket::Mutation(*revision.peek())
        };
        if concurrent {
            control_pending.set(true);
        } else {
            working.set(true);
        }
        failure.set(None);
        spawn(async move {
            let result = apply(&handle, action).await;
            if ticket.current(*reads.peek(), *revision.peek()) {
                match result {
                    Ok(next) => plan.set(next),
                    Err(error) => failure.set(Some(error.to_string())),
                }
            }
            if !reading {
                // Invalidate every snapshot started before the mutation finished.
                reads += 1;
                let final_read = *reads.peek();
                let latest = handle.invoice_snapshot().await;
                if final_read == *reads.peek() {
                    match latest {
                        Ok(next) => plan.set(next),
                        Err(error) => failure.set(Some(error.to_string())),
                    }
                }
            }
            if concurrent {
                control_pending.set(false);
            } else {
                working.set(false);
            }
            loading.set(false);
        });
    });

    let _ = use_future(move || async move {
        loop {
            let handle = client.peek().clone();
            if let Some(handle) = handle {
                match handle.invoice_snapshot().await {
                    Ok(next) => plan.set(next),
                    Err(error) => failure.set(Some(error.to_string())),
                }
                loading.set(false);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        loop {
            tokio::time::sleep(Duration::from_millis(750)).await;
            time.set(now());
            if let Some(handle) = client.peek().as_ref() {
                let next = handle.invoice_activity();
                if next != *activity.peek() {
                    activity.set(next);
                }
            }
            // The maintenance CLI can pause or cancel a plan even at an idle gate.
            let observable = plan.peek().as_ref().is_some_and(|p| {
                matches!(
                    p.status,
                    Status::Running
                        | Status::Reserved
                        | Status::Cancelling
                        | Status::AwaitingApproval
                )
            });
            if (observable || *working.peek() || *control_pending.peek())
                && let Some(handle) = client.peek().clone()
            {
                let epoch = *reads.peek();
                if let Ok(next) = handle.invoice_snapshot().await
                    && epoch == *reads.peek()
                    && (observable || *working.peek() || *control_pending.peek())
                    && *plan.peek() != next
                {
                    plan.set(next);
                }
            }
        }
    });

    let log = use_resource(move || {
        let handle = client();
        let show = tab() == Tab::Log;
        let _ = revision();
        let _ = plan.read();
        async move {
            if let Some(handle) = handle.filter(|_| show) {
                Some(
                    handle
                        .invoice_audit()
                        .await
                        .map_err(|error| error.to_string()),
                )
            } else {
                None
            }
        }
    });
    let changes = use_resource(move || {
        let handle = client();
        let key = plan.read().as_ref().and_then(review_key);
        let _ = revision();
        let show = tab() == Tab::Review;
        async move {
            if let (Some(handle), Some(key)) = (handle.filter(|_| show), key) {
                Some((
                    key,
                    handle
                        .invoice_diff()
                        .await
                        .map_err(|error| error.to_string()),
                ))
            } else {
                None
            }
        }
    });
    let bound = use_resource(move || {
        let client = client();
        let seed = plan
            .read()
            .as_ref()
            .filter(|p| p.seed.runtime.is_some())
            .map(|p| p.seed.clone());
        async move {
            if let (Some(handle), Some(seed)) = (client, seed)
                && handle.invoice_authorized(seed.clone()).await
            {
                Some(seed)
            } else {
                None
            }
        }
    });
    let supported = client
        .read()
        .as_ref()
        .is_some_and(Client::invoice_supported);
    let ready = client.read().is_some() && !loading();
    let pending = working();
    let command_pending = control_pending();
    let plan_data = plan.read();
    let request = plan_data
        .as_ref()
        .filter(|plan| plan.status == Status::AwaitingApproval);
    let invoice_expiry = request.and_then(|plan| plan.gate.as_ref().map(|gate| gate.expires_at));
    let (atlas_label, atlas_expiry) = atlas().unwrap_or(("Stato da verificare", None));
    let [invoice_fresh, atlas_fresh] = unexpired_gates(time(), invoice_expiry, atlas_expiry);
    let invoice_pending = request.is_some();
    let atlas_pending = atlas_expiry.is_some();
    let rows = queue_rows(inbox(), invoice_pending, atlas_pending);
    let mut inbox_control = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut focused_row = use_signal(|| None::<usize>);
    let transfer = inbox() && focused_row.peek().is_some_and(|index| !rows[index]);
    use_effect(use_reactive!(|transfer| {
        if transfer && let Some(control) = inbox_control.peek().clone() {
            focused_row.set(None);
            spawn(async move {
                let _ = control.set_focus(true).await;
            });
        }
    }));
    let inbox_count = queue_rows(true, invoice_pending, atlas_pending)
        .into_iter()
        .filter(|visible| *visible)
        .count();
    let queue_count = rows.len();
    let invoice_label = if invoice_pending && !invoice_fresh {
        "Decisione scaduta"
    } else if request.is_some_and(|p| p.paused) {
        "Decisione sospesa"
    } else {
        plan_data
            .as_ref()
            .map_or("Da avviare", |p| plan_status(p).0)
    };
    let atlas_label = if atlas_pending && !atlas_fresh {
        "Decisione scaduta"
    } else {
        atlas_label
    };

    rsx! {
        section { class: "fixture", aria_label: "Fixture sintetiche",
            div { class: "between",
                div {
                    div { class: "eyebrow active", Icon { glyph: Glyph::Activity } "Fixture sintetiche" }
                    h1 { "Attività locali" }
                }
                div { class: "actions",
                    if pending {
                        span { class: "connection blue", role: "status", "Operazione in corso" }
                    } else if ready {
                        span { class: "connection positive", role: "status", "Archivio locale" }
                    }
                    IconButton {
                        glyph: Glyph::Refresh, label: "Rileggi fixture",
                        disabled: !ready || command_pending,
                        on_click: move |_| submit.call(Action::Read),
                    }
                }
            }
            match activity() {
                InvoiceActivity::Idle=>rsx!{},
                InvoiceActivity::Resuming=>rsx!{p {role:"status","Ripresa del piano in corso"}},
                InvoiceActivity::RuntimeUnavailable=>rsx!{p {class:"notice warning",role:"alert","T3 non disponibile. Ripristina il bundle verificato e scegli Riprendi piano oppure annulla."}},
                InvoiceActivity::Unconfirmed=>rsx!{p {class:"notice warning",role:"alert","Ripresa non confermata. Rileggi il registro e riconcilia il piano."}},
            }
            if let Some(message) = failure.read().as_ref() {
                p { class: "notice warning", role: "alert", "{message}" }
            }
            div { class: "panel fixture-board",
                aside { aria_label: "Attività",
                    div { class: "fixture-tabs",
                        button { r#type: "button", aria_pressed: !inbox(), onclick: move |_| inbox.set(false), Icon { glyph: Glyph::Rows } "Coda {queue_count}" }
                        button { r#type: "button", aria_pressed: inbox(), onmounted:move |event|inbox_control.set(Some(event.data())), onclick: move |_| inbox.set(true), Icon { glyph: Glyph::Inbox } "Inbox {inbox_count}" }
                    }
                    if rows[0] {
                        button { class: "fixture-row", r#type: "button", onfocus:move |_|focused_row.set(Some(0)),onblur:move |_|focused_row.set(None),onclick: move |_| tab.set(if invoice_pending {Tab::Review} else {Tab::Plan}),
                            span { class: "mono active", "Invoice Toy" }
                            b { "Calcolo della fattura" }
                            small { class: "muted", "{invoice_label}" }
                        }
                    }
                    if rows[1] {
                        button { class: "fixture-row", r#type: "button", onfocus:move |_|focused_row.set(Some(1)),onblur:move |_|focused_row.set(None),onclick: move |_| open_atlas.call(()),
                            span { class: "mono active", "Atlas Toy" }
                            b { "Genera la prova di esecuzione" }
                            small { class: "muted", "{atlas_label}" }
                        }
                    }
                    if atlas().is_none() {
                        p { role: "status", "Stato Atlas da verificare" }
                    } else if inbox() && inbox_count == 0 && ready && failure.read().is_none() {
                        p { class: "notice muted", "Nessuna decisione in attesa." }
                    }
                }
                div { class: "fixture-inspector",
                    if !ready {
                        p { role: "status", class: "muted", "Apertura del registro della fixture…" }
                    } else if let Some(current) = &*plan_data {
                        {render_plan(current, Panel {
                            tab,
                            submit,
                            pending,
                            control_pending: command_pending,
                            bound: bound.read().as_ref().and_then(Option::as_ref)==Some(&current.seed),
                            time: time(),
                            supported,
                            log,
                            changes,
                        })}
                    } else {
                        h2 { "Calcolo della fattura" }
                        p { class: "muted", "Esegui il piano Invoice Toy in un repository sintetico indipendente, con worker locali." }
                        if !supported {
                            p { class: "notice warning", "L'esecuzione di Invoice non è disponibile su questo sistema." }
                        }
                        label {
                            "Scenario"
                            select {
                                disabled: pending || !supported,
                                onchange: move |event| scenario.set(match event.value().as_str() {
                                    "conflict" => Scenario::Conflict,
                                    "exhausted" => Scenario::Exhausted,
                                    _ => Scenario::Standard,
                                }),
                                option { value: "standard", "Standard" }
                                option { value: "conflict", "Conflitto" }
                                option { value: "exhausted", "Tentativi esauriti" }
                            }
                        }
                        button {
                            r#type: "button", class: "btn accent action-start", disabled: pending || !supported,
                            onclick: move |_| submit.call(Action::Run(scenario())),
                            Icon { glyph: Glyph::Workflow } "Avvia piano locale"
                        }
                        if supported && forgecrade_application::T3Diagnostic::SUPPORTED && scenario()==Scenario::Standard {
                            button {r#type:"button",class:"btn",disabled:pending,onclick:move |_|{
                                spawn(async move{
                                    if confirm("Autorizza Invoice T3 offline","Solo fixture sintetica e peer isolato senza rete. Massimo 4 turni, 2 in parallelo, 5 minuti. Il consenso vale solo per questo piano.".to_string()).await
                                    && let Some(bundle)=crate::projects::choose_directory("Seleziona T3 Code 0.1.16 per Invoice").await{
                                        submit.call(Action::Offline(bundle));
                                    }
                                });
                            },"Avvia Invoice T3 offline"}
                        }
                    }
                }
            }
            footer { "Solo su questo computer · Fixture Invoice Toy" }
        }
    }
}

async fn apply(client: &Client, action: Action) -> Result<Option<Plan>, AppError> {
    match action {
        Action::Read => client.invoice_snapshot().await,
        Action::Reconcile => client.invoice_reconcile().await,
        Action::Offline(bundle) => {
            client
                .invoice_offline(
                    bundle,
                    forgecrade_application::invoice::Limits {
                        turns: 4,
                        ..Default::default()
                    },
                )
                .await
        }
        Action::Run(scenario) => client.invoice_run(scenario).await,
        Action::Control(control) => client.invoice_control(control).await,
        Action::Decide(decision) => client.invoice_decide(*decision).await,
    }
}

fn review_key(plan: &Plan) -> Option<String> {
    let review = plan.reviews.last()?;
    Some(format!(
        "{}-{:?}-{}-{}-{:?}",
        plan.seed.run,
        plan.status,
        plan.reviews.len(),
        review.sha,
        plan.gate.as_ref().map(|gate| gate.id)
    ))
}

type AuditView = Option<Result<Vec<AuditEntry>, String>>;
type DiffView = Option<(String, Result<Option<String>, String>)>;

struct Panel {
    tab: Signal<Tab>,
    submit: Callback<Action>,
    pending: bool,
    control_pending: bool,
    time: Option<u64>,
    supported: bool,
    bound: bool,
    log: Resource<AuditView>,
    changes: Resource<DiffView>,
}

fn render_plan(plan: &Plan, panel: Panel) -> Element {
    let Panel {
        mut tab,
        submit,
        pending,
        control_pending,
        time,
        supported,
        bound,
        log,
        changes,
    } = panel;
    let active_tab = tab();
    let diff = changes.read();
    let bound_diff = diff
        .as_ref()
        .and_then(Option::as_ref)
        .filter(|(id, _)| review_key(plan).as_ref() == Some(id));
    let clear_to_approve = bound_diff.is_some_and(|(_, result)| matches!(result, Ok(Some(_))));
    let history = log.read();
    let (label, tone) = plan_status(plan);
    let local = plan.seed.runtime.is_none();
    let controls_available = (local || bound)
        && matches!(
            plan.status,
            Status::Running | Status::Reserved | Status::Cancelling | Status::AwaitingApproval
        );
    let run = plan.seed.run;
    let pause_action = if plan.paused {
        ControlAction::Resume
    } else {
        ControlAction::Pause
    };
    let pause_label = if plan.paused {
        "Riprendi piano"
    } else {
        "Sospendi piano"
    };
    rsx! {
        div { class: "between",
            div {
                div { class: "eyebrow muted", if local {"Invoice Toy / Worker locali"} else {"Invoice Toy / T3"} }
                if !local && !bound {p {role:"status", "Piano T3 in sola lettura. Esecuzione e decisioni richiedono un adapter qualificato."}}
                h2 { "Calcolo della fattura" }
            }
            Badge { label, tone }
        }
        dl { class: "metrics",
            div { dt { "Turni prenotati" } dd { "{plan.turns}" } }
            div { dt { "Revisioni registrate" } dd { "{plan.reviews.len()}" } }
            div { dt { "Tentativi in attesa" } dd { "{plan.pending.len()}" } }
        }
        div { class: "fixture-tabs", aria_label: "Viste del piano",
            button { r#type: "button", aria_pressed: active_tab == Tab::Plan, onclick: move |_| tab.set(Tab::Plan), Icon { glyph: Glyph::Workflow } "Piano" }
            button { r#type: "button", aria_pressed: active_tab == Tab::Review, onclick: move |_| tab.set(Tab::Review), Icon { glyph: Glyph::File } "Diff e test" }
            button { r#type: "button", aria_pressed: active_tab == Tab::Log, onclick: move |_| tab.set(Tab::Log), Icon { glyph: Glyph::Terminal } "Log" }
        }
        match active_tab {
            Tab::Plan => rsx! {
                ol { class: "plan-list",
                    for node in &plan.seed.graph.nodes {
                        {
                            let name = module_name(node.id);
                            let review = plan.reviews.iter().rev().find(|r| r.task == node.id);
                            let job=plan.pending.iter().find(|job|job.task==node.id);
                            let (module_label,module_tone)=module_status(plan.status,job.map(|j|j.attempt),review.map(|r|(r.attempt,r.scope.pass && r.arithmetic.pass)));
                            rsx! {
                                li { key: "{name}",
                                    code { "{name}" }
                                    span { class: "muted",
                                        if node.needs.is_empty() { "Dalla base" }
                                        else { "Dopo {node.needs.iter().map(|module| module_name(*module)).collect::<Vec<_>>().join(\" + \")}" }
                                    }
                                    Badge { label: module_label, tone: module_tone }
                                }
                            }
                        }
                    }
                }
                if let Some(limits) = plan.seed.limits {
                    small { class: "muted", "Limiti del piano · {limits.concurrency} worker · {limits.turns} turni · {limits.duration_ms} ms" }
                }
            },
            Tab::Review => rsx! {
                if let Some((_, outcome)) = bound_diff {
                    match outcome {
                        Ok(Some(content)) => rsx! { pre { class: "diff evidence", "{content}" } },
                        _ => rsx! { p { class: "notice warning", role: "alert", "Diff non verificabile. L'approvazione resta sospesa." } },
                    }
                } else if plan.status == Status::AwaitingApproval {
                    p { class: "muted", role: "status", "Verifica del diff candidato…" }
                }
                h3 { "Test e revisioni conservate" }
                if let Some(candidate) = &plan.candidate {
                    ShaLine { value: candidate.sha.to_string(), label: "Candidato revisionato" }
                    pre { class: "evidence", "{candidate.tests}" }
                }
                if plan.reviews.is_empty() { p { class: "muted", "Nessuna revisione disponibile." } }
                ul { class: "audit-list",
                    for review in &plan.reviews {
                        li { key: "{module_name(review.task)}-{review.attempt}",
                            b { "{module_name(review.task)} · T{review.attempt}" }
                            span { "Ambito · " if review.scope.pass { "Superato" } else { "Fallito" } }
                            span { "Calcolo · " if review.arithmetic.pass { "Superato" } else { "Fallito" } }
                            ShaLine { value: review.sha.to_string(), label: "Commit revisionato" }
                        }
                    }
                }
            },
            Tab::Log => rsx! {
                ShaLine { value: plan.seed.base_sha.to_string(), label: "Base" }
                h3 { "Registro eventi" }
                match history.as_ref().and_then(Option::as_ref) {
                    Some(Ok(events)) => rsx! {
                        ol { class: "audit-list",
                            for entry in events {
                                li { key: "{entry.sequence}",
                                    span { class: "mono muted", "{entry.sequence}" }
                                    b { "{event_name(entry.kind)}" }
                                    if let Some(detail) = &entry.detail {
                                        span { class: "muted", "{detail}" }
                                    }
                                }
                            }
                        }
                    },
                    Some(Err(message)) => rsx! { p { role: "alert", class: "warning", "{message}" } },
                    None => rsx! { p { role: "status", class: "muted", "Lettura del registro…" } },
                }
            },
        }
        if controls_available {
            div { class: "actions",
                if plan.status != Status::Cancelling && supported {
                    {
                        let paused = plan.paused;
                        rsx! { button { r#type: "button", class: "btn outline", disabled: control_pending || (paused && pending),
                            onclick: move |_| {
                                let control = Control::new(run, pause_action);
                                submit.call(Action::Control(control));
                            },
                            "{pause_label}"
                        } }
                    }
                    button { r#type: "button", class: "btn outline", disabled: control_pending,
                        onclick: move |_| submit.call(Action::Control(Control::new(run, ControlAction::Cancel))),
                        "Annulla piano"
                    }
                }
                if !pending && (plan.seed.runtime.is_none() || bound) {
                    button { r#type: "button", class: "btn outline", disabled: control_pending,
                        onclick: move |_| submit.call(Action::Reconcile),
                        "Riconcilia piano"
                    }
                }
            }
        }
        if (local || bound) && plan.status == Status::Approved && !pending {
            button { r#type: "button", class: "btn outline action-start", disabled: control_pending,
                onclick: move |_| submit.call(Action::Reconcile), "Verifica consegna"
            }
        }
        if let Some(gate) = &plan.gate {
            Gate {
                gate: gate.clone(),
                enabled: (local || bound) && !plan.paused && !pending && !control_pending && supported && plan.status == Status::AwaitingApproval,
                approve_enabled: clear_to_approve,
                time,
                submit,
            }
        }
    }
}

#[component]
fn Gate(
    gate: Approval,
    enabled: bool,
    approve_enabled: bool,
    time: Option<u64>,
    submit: Callback<Action>,
) -> Element {
    let mut gate_focus = use_signal(|| false);
    let expired = time.is_none_or(|value| value >= gate.expires_at);
    let expires_in = time.map_or(0, |time| {
        gate.expires_at.saturating_sub(time).div_ceil(1000)
    });
    let accept = gate.clone();
    rsx! {
        div { class: "gate-summary",
            div { class: "eyebrow active", Icon { glyph: Glyph::Shield } "Integrazione locale" }
            p { "Rischio locale · " code { "{Destination::REF}" } }
            ShaLine { value: gate.base_sha.to_string(), label: "Base approvata" }
            if let Some(candidate) = gate.candidate_sha {
                ShaLine { value: candidate.to_string(), label: "Candidato verificato" }
            }
            for source in &gate.sources {
                div { key: "{module_name(source.task)}", class: "between",
                    span { "{module_name(source.task)} · T{source.attempt}" }
                    code { "{source.sha}" }
                }
            }
            if expired { {crate::visual::gate_notice(gate_focus, "Approvazione scaduta")} }
            else { p { class: "muted", "Scadenza tra {expires_in / 60}m {expires_in % 60}s" } }
            if enabled && !expired {
                if !approve_enabled {
                    p { class: "muted", "Controlla «Diff e test» prima di approvare." }
                }
                div { class: "actions",
                    onfocusin: move |_| gate_focus.set(true),
                    onfocusout: move |_| gate_focus.set(false),
                    button {
                        r#type: "button", class: "btn accent", disabled: !approve_enabled,
                        onclick: move |_| {
                            let gate = accept.clone();
                            async move {
                                let revisions = gate.sources.iter()
                                    .map(|source| format!("{} · {}", module_name(source.task), source.sha))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                if confirm("Integra la fattura", format!("Destinazione {}\n{}\nRischio locale.", Destination::REF, revisions)).await {
                                    submit.call(Action::Decide(Box::new(Decision { gate, choice: Choice::Approve })));
                                }
                            }
                        },
                        "Approva integrazione"
                    }
                    button {
                        r#type: "button", class: "btn outline",
                        onclick: move |_| {
                            let gate = gate.clone();
                            async move {
                                if confirm("Rifiuta integrazione", format!("Rifiutare la consegna verso {}?", Destination::REF)).await {
                                    submit.call(Action::Decide(Box::new(Decision { gate, choice: Choice::Reject })));
                                }
                            }
                        },
                        "Rifiuta integrazione"
                    }
                }
            }
        }
    }
}

fn module_status(
    status: Status,
    pending: Option<u8>,
    review: Option<(u8, bool)>,
) -> (String, &'static str) {
    if let Some(attempt) = pending {
        let (label, tone) = match status {
            Status::Cancelled => ("Annullato", "muted"),
            Status::Cancelling => ("Annullamento in corso", "warning"),
            Status::Reserved => ("Prenotato", "blue"),
            _ => ("Senza conferma", "warning"),
        };
        return (format!("{label} · tentativo {attempt}"), tone);
    }
    match review {
        Some((n, true)) => (format!("Verificato · tentativo {n}"), "positive"),
        Some((n, false)) => (format!("Controlli non superati · tentativo {n}"), "warning"),
        None if matches!(status, Status::Cancelled | Status::Cancelling) => {
            ("Non avviato".into(), "muted")
        }
        None => ("In attesa".into(), "muted"),
    }
}

const fn module_name(module: Module) -> &'static str {
    match module {
        Module::Net => "net",
        Module::Tax => "tax",
        Module::Total => "total",
        Module::Summary => "summary",
    }
}

const fn plan_status(plan: &Plan) -> (&'static str, &'static str) {
    if plan.paused && matches!(plan.status, Status::Running | Status::Reserved) {
        return ("In pausa", "warning");
    }
    if plan.hold.is_some() && matches!(plan.status, Status::Running | Status::Reserved) {
        return ("Da riconciliare", "warning");
    }
    match plan.status {
        Status::Running | Status::Reserved => ("In esecuzione", "blue"),
        Status::Cancelling => ("Annullamento in corso", "warning"),
        Status::Cancelled => ("Piano annullato", "muted"),
        Status::BudgetExhausted => ("Budget esaurito", "warning"),
        Status::Exhausted => ("Tentativi esauriti", "warning"),
        Status::AwaitingApproval => ("In attesa di decisione", "warning"),
        Status::Approved => ("Consegna in verifica", "blue"),
        Status::Rejected => ("Integrazione rifiutata", "bad"),
        Status::Invalidated => ("Integrazione invalidata", "warning"),
        Status::Conflict => ("Conflitto", "bad"),
        Status::Integrated => ("Integrazione verificata", "positive"),
    }
}

const fn event_name(event: EventKind) -> &'static str {
    match event {
        EventKind::Planned => "Piano registrato",
        EventKind::Reserved => "Turni prenotati",
        EventKind::DashboardRequested => "Comando ricevuto",
        EventKind::CandidateReserved => "Candidato da verificare",
        EventKind::Unconfirmed => "Esito incerto",
        EventKind::Heartbeat => "Esecuzione confermata",
        EventKind::Reclaimed => "Esecuzione riconciliata",
        EventKind::Controlled => "Controllo registrato",
        EventKind::Stopped => "Piano fermato",
        EventKind::Limited => "Limite del piano raggiunto",
        EventKind::Reviewed => "Revisione registrata",
        EventKind::CandidateReviewed => "Candidato verificato",
        EventKind::CandidatePaused => "Candidato sospeso",
        EventKind::Requested => "Integrazione richiesta",
        EventKind::Decided => "Decisione registrata",
        EventKind::Conflict => "Conflitto rilevato",
        EventKind::Invalidated => "Approvazione invalidata",
        EventKind::Integrated => "Integrazione verificata",
    }
}

fn queue_rows(inbox: bool, invoice_open: bool, atlas_open: bool) -> [bool; 2] {
    [!inbox || invoice_open, !inbox || atlas_open]
}

fn unexpired_gates(time: Option<u64>, invoice: Option<u64>, atlas: Option<u64>) -> [bool; 2] {
    [invoice, atlas].map(|expiry| time.zip(expiry).is_some_and(|(now, end)| now < end))
}

#[cfg(test)]
mod inbox_tests {
    use super::*;
    #[test]
    fn running_refresh_cannot_discard_terminal_mutation() {
        let run = Ticket::Mutation(1);
        let refresh = Ticket::Read(2);
        let mut status = None;
        for (ticket, update) in [(refresh, Status::Running), (run, Status::AwaitingApproval)] {
            if ticket.current(2, 1) {
                status = Some(update);
            }
        }
        assert_eq!(status, Some(Status::AwaitingApproval));
        assert!(!refresh.current(3, 1));
        assert!(!run.current(4, 2));
    }

    #[test]
    fn reservations_supersede_prior_attempts_but_keep_completed_results() {
        assert_eq!(
            super::module_status(Status::Reserved, Some(2), Some((1, false))).0,
            "Prenotato · tentativo 2"
        );
        assert_eq!(
            super::module_status(Status::Cancelled, Some(1), None).0,
            "Annullato · tentativo 1"
        );
        assert_eq!(
            super::module_status(Status::Cancelled, None, Some((1, true))).0,
            "Verificato · tentativo 1"
        );
        assert_eq!(
            super::module_status(Status::Cancelled, None, None).0,
            "Non avviato"
        );
    }

    #[test]
    fn queue_keeps_both_profiles_and_inbox_tracks_consumption_independently_of_expiry() {
        assert_eq!(queue_rows(false, false, false), [true, true]);
        assert_eq!(queue_rows(true, false, false), [false, false]);
        assert_eq!(queue_rows(true, true, true), [true, true]);
        assert_eq!(queue_rows(true, true, false), [true, false]);
        assert_eq!(queue_rows(true, false, true), [false, true]);
    }

    #[test]
    fn pending_decisions_follow_expiry_and_concurrent_consumption() {
        assert_eq!(unexpired_gates(Some(1), None, None), [false, false]);
        assert_eq!(unexpired_gates(Some(1), None, Some(3)), [false, true]);
        assert_eq!(unexpired_gates(Some(1), Some(2), Some(3)), [true, true]);
        assert_eq!(unexpired_gates(Some(2), Some(2), Some(3)), [false, true]);
        assert_eq!(unexpired_gates(Some(2), Some(2), None), [false, false]);
    }
}
