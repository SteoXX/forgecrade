//! Atlas Toy task proofs, immutable event sequence and scoped approval.

use dioxus::prelude::*;
use forgecrade_application::{Client, FixtureChoice, Sha, TaskGate, TaskState, TaskTransition};
use std::time::Duration;

use crate::projects::{
    ShaLine,
    workflow::{confirm, now},
};
use crate::visual::{Badge, Glyph, Icon, IconButton};

#[derive(Clone)]
enum Action {
    Read,
    Register,
    Start(Sha),
    Decide(TaskGate, FixtureChoice),
}

#[component]
pub(crate) fn Task(
    client: Signal<Option<Client>>,
    working: Signal<bool>,
    mut focus_task: Signal<bool>,
) -> Element {
    let mut heading = use_signal(|| None::<std::rc::Rc<MountedData>>);
    use_effect(move || {
        if focus_task()
            && let Some(title) = heading()
        {
            focus_task.set(false);
            spawn(async move {
                let _ = title.set_focus(true).await;
            });
        }
    });
    let mut snapshot = use_signal(|| None::<TaskState>);
    let mut problem = use_signal(|| None::<String>);
    let mut gate_focus = use_signal(|| false);
    let mut clock = use_signal(now);
    let submit = use_callback(move |action: Action| {
        if *working.peek() {
            return;
        }
        let source = client.peek().clone();
        if let Some(source) = source {
            working.set(true);
            spawn(async move {
                let result = match action {
                    Action::Read => source.task_view().await,
                    Action::Register => source.task_register().await,
                    Action::Start(base) => source.task_start(base).await,
                    Action::Decide(gate, choice) => source.task_decide(gate, choice).await,
                };
                match result {
                    Ok(next) => {
                        snapshot.set(Some(next));
                        problem.set(None);
                    }
                    Err(error) => problem.set(Some(error.to_string())),
                }
                working.set(false);
            });
        }
    });
    let _ = use_future(move || async move {
        loop {
            let source = client.peek().clone();
            if let Some(source) = source {
                match source.task_view().await {
                    Ok(next) => snapshot.set(Some(next)),
                    Err(error) => problem.set(Some(error.to_string())),
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            clock.set(now());
            if *working.peek()
                && let Some(source) = client.peek().clone()
                && let Ok(next) = source.task_view().await
                && *working.peek()
            {
                let is_newer = snapshot
                    .peek()
                    .as_ref()
                    .is_none_or(|current| next.events.len() > current.events.len());
                if is_newer {
                    snapshot.set(Some(next));
                }
            }
        }
    });
    let state = snapshot.read();
    let busy = working();
    let latest = state
        .as_ref()
        .and_then(|state| state.events.last().map(|event| &event.transition));
    let evidence = state.as_ref().and_then(|state| {
        state.events.iter().rev().find_map(|event| {
            if let TaskTransition::AwaitingApproval { gate, diff } = &event.transition {
                Some((gate, diff))
            } else {
                None
            }
        })
    });
    rsx! {
        section { class: "fixture", aria_label: "Task Atlas",
            div { class: "between",
                div {
                    div { class: "eyebrow active", Icon { glyph: Glyph::File } "Atlas Toy · Fixture sintetica" }
                    h1 { tabindex:"-1",onmounted:move |event|heading.set(Some(event.data())), "Genera la prova di esecuzione" }
                }
                IconButton { glyph: Glyph::Refresh, label: "Rileggi task", disabled: busy, on_click: move |_| submit.call(Action::Read) }
            }
            if let Some(error) = problem.read().as_ref() {
                p { class: "notice warning", role: "alert", "{error}" }
            }
            if let Some(state) = state.as_ref() {
                div { class: "panel fixture-board", aria_busy: busy,
                    aside { aria_label: "Cronologia del task",
                        h3 { "Registro locale" }
                        ol { class: "audit-list",
                            for entry in state.events.iter().rev() {
                                li { key: "{entry.sequence}", code { "#{entry.sequence}" } b { "{label(&entry.transition).0}" } }
                            }
                        }
                    }
                    div { class: "fixture-inspector",
                        if let Some(transition) = latest {
                            {
                                let (title, tone) = label(transition);
                                rsx! {
                                    div { class: "between", h2 { "Prova di esecuzione" } Badge { label: title, tone } }
                                    if let TaskTransition::Registered { base_sha, .. } = transition {
                                        {
                                            let base = *base_sha;
                                            rsx! {
                                                ShaLine { value: base.to_string(), label: "Base verificata" }
                                                button {
                                                    class: "btn accent action-start", r#type: "button", disabled: busy,
                                                    onclick: move |_| submit.call(Action::Start(base)),
                                                    "Avvia il task"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            h2 { "Prova di esecuzione" }
                            p { class: "muted", "Registra un repository di prova per produrre e verificare un artifact locale." }
                            button {
                                class: "btn accent action-start", r#type: "button", disabled: busy,
                                onclick: move |_| submit.call(Action::Register),
                                "Registra Atlas Toy"
                            }
                        }
                        if busy && evidence.is_none() {
                            p { role: "status", class: "connection blue", "Operazione in corso…" }
                        }
                        if let Some((gate, diff)) = evidence {
                            {
                                let exact = matches!(latest, Some(TaskTransition::AwaitingApproval { .. }));
                                let unexpired = clock().is_some_and(|time| time < gate.expires_at);
                                let approve = gate.clone();
                                let reject = gate.clone();
                                rsx! {
                                    h3 { "Revisione del diff" }
                                    ShaLine { value: gate.base_sha.to_string(), label: "Revisione di base" }
                                    ShaLine { value: gate.diff_hash.clone(), label: "Impronta del diff" }
                                    pre { class: "diff evidence", "{diff}" }
                                    if let Some(result @ (TaskTransition::Approved{..}|TaskTransition::Rejected{..})) = latest {
                                        {crate::visual::gate_notice(gate_focus,label(result).0)}
                                    }
                                    if exact && !unexpired {
                                        {crate::visual::gate_notice(gate_focus, "Approvazione scaduta")}
                                    }
                                    if exact && unexpired {
                                        div { class: "gate-summary",
                                            div { class: "eyebrow active", Icon { glyph: Glyph::Shield } "Audit locale · Rischio basso" }
                                            div { class: "actions",
                                                onfocusin: move |_| gate_focus.set(true),
                                                onfocusout: move |_| gate_focus.set(false),
                                                button {
                                                    class: "btn accent", r#type: "button", aria_disabled: busy,
                                                    onclick: move |_| {
                                                        let gate = approve.clone();
                                                        async move {
                                                            if !*working.peek() && confirm("Approva risultato", format!("Registrare nell'audit locale il diff {} sulla base {}?", gate.diff_hash, gate.base_sha)).await {
                                                                submit.call(Action::Decide(gate, FixtureChoice::Approve));
                                                            }
                                                        }
                                                    },
                                                    "Approva risultato"
                                                }
                                                button {
                                                    class: "btn outline", r#type: "button", aria_disabled: busy,
                                                    onclick: move |_| {
                                                        let gate = reject.clone();
                                                        async move {
                                                            if !*working.peek() && confirm("Rifiuta risultato", format!("Rifiutare il diff {}?", gate.diff_hash)).await {
                                                                submit.call(Action::Decide(gate, FixtureChoice::Reject));
                                                            }
                                                        }
                                                    },
                                                    "Rifiuta risultato"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else if problem.read().is_none() {
                p { class: "panel loading", role: "status", "Apertura del registro locale…" }
            }
        }
    }
}

pub(crate) const fn label(transition: &TaskTransition) -> (&'static str, &'static str) {
    match transition {
        TaskTransition::Registered { .. } => ("Registrato", "positive"),
        TaskTransition::Queued => ("In coda", "muted"),
        TaskTransition::Dispatched => ("Inviato", "blue"),
        TaskTransition::Paused => ("Da riconciliare", "warning"),
        TaskTransition::Testing { .. } => ("Test in corso", "blue"),
        TaskTransition::Failed { .. } => ("Verifica non superata", "bad"),
        TaskTransition::AwaitingApproval { .. } => ("In attesa di decisione", "warning"),
        TaskTransition::Invalidated => ("Approvazione invalidata", "warning"),
        TaskTransition::Approved { .. } => ("Risultato approvato", "positive"),
        TaskTransition::Rejected { .. } => ("Risultato rifiutato", "bad"),
    }
}
