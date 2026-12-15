//! Minutes fixture and its exact, expiring delivery decision.

use dioxus::prelude::*;
use forgecrade_application::{
    Choice, Client, MinutesGate, MinutesProject, MinutesStatus, MinutesView, minutes_profile,
};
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
    Start(MinutesProject),
    Offline(MinutesProject, std::path::PathBuf),
    Reassociate(MinutesProject),
    Decide(MinutesGate, Choice),
}

#[component]
pub(crate) fn Minutes(
    checks_available: bool,
    client: Signal<Option<Client>>,
    working: Signal<bool>,
) -> Element {
    let mut view = use_signal(|| None::<MinutesView>);
    let mut failure = use_signal(|| None::<String>);
    let mut clock = use_signal(now);
    let mut gate_focus = use_signal(|| false);
    let observer = use_hook(|| std::sync::Arc::new(tokio::sync::Mutex::new(())));
    let actions = observer.clone();
    let submit = use_callback(move |action: Action| {
        if *working.peek() {
            return;
        }
        let source = client.peek().clone();
        if let Some(source) = source {
            working.set(true);
            let actions = actions.clone();
            spawn(async move {
                let _guard = actions.lock().await;
                let result = match action {
                    Action::Read => source.minutes_view().await,
                    Action::Register => source.minutes_register().await,
                    Action::Reassociate(project) => source.minutes_reassociate(project).await,
                    Action::Start(project) => source.minutes_start(project).await,
                    Action::Offline(project, bundle) => {
                        source.minutes_offline(project, bundle).await
                    }
                    Action::Decide(gate, choice) => source.minutes_decide(gate, choice).await,
                };
                match result {
                    Ok(next) => {
                        view.set(Some(next));
                        failure.set(None);
                    }
                    Err(error) => failure.set(Some(error.to_string())),
                }
                working.set(false);
            });
        }
    });
    let _ = use_future(move || {
        let observer = observer.clone();
        async move {
            loop {
                let source = client.peek().clone();
                if let Some(source) = source {
                    let _guard = observer.lock().await;
                    match source.minutes_view().await {
                        Ok(next) => view.set(Some(next)),
                        Err(error) => failure.set(Some(error.to_string())),
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                clock.set(now());
                if *working.peek()
                    || !view
                        .peek()
                        .as_ref()
                        .is_some_and(|state| state.status == MinutesStatus::Review)
                {
                    continue;
                }
                let Some(source) = client.peek().clone() else {
                    continue;
                };
                let Ok(_guard) = observer.try_lock() else {
                    continue;
                };
                let result = source.minutes_view().await;
                if *working.peek() {
                    continue;
                }
                match result {
                    Ok(next) if view.peek().as_ref() != Some(&next) => view.set(Some(next)),
                    Ok(_) => {}
                    Err(error) => {
                        failure.set(Some(error.to_string()));
                        if let Some(state) = view.write().as_mut() {
                            state.gate = None;
                            state.status = MinutesStatus::Paused;
                        }
                    }
                }
            }
        }
    });
    let data = view.read();
    let busy = working();
    // Capture focus before removing the controls, which can dispatch focusout.
    let expiry = data
        .as_ref()
        .and_then(|view| view.gate)
        .and_then(|gate| expiry_focus(clock(), gate.expires_at, *gate_focus.peek()));
    rsx! {
        section { class: "fixture", aria_label: "Minutes",
            div { class: "between",
                div {
                    div { class: "eyebrow active", Icon { glyph: Glyph::Clipboard } "Fixture sintetica · Peer locale" }
                    h1 { "Formattazione orari" }
                }
                IconButton { glyph: Glyph::Refresh, label: "Rileggi Minutes", disabled: busy, on_click: move |_| submit.call(Action::Read) }
            }
            if let Some(error) = failure.read().as_ref() {
                p { class: "notice warning", role: "alert", "{error}" }
            }
            div { class: "panel project-panel", aria_busy: busy,
                div { class: "between",
                    h2 { "Minutes" }
                    if busy {
                        span { class: "connection blue", role: "status", "Operazione in corso…" }
                    } else if let Some(data) = data.as_ref() {
                        {
                            let (label, tone) = status_label(data.status);
                            rsx! { Badge { label, tone } }
                        }
                    }
                }
                p { "{minutes_profile::REQUEST}" }
                p { "{minutes_profile::CRITERION}" }
                p { "Test consentito · " code { "{minutes_profile::COMMAND}" } }
                if let Some(data) = data.as_ref() {
                    if let Some(project) = data.project {
                        ShaLine { value: project.base.to_string(), label: "Revisione di base" }
                        if data.reassociation_available && checks_available {
                            button { class: "btn outline", r#type: "button", disabled: busy,
                                onclick: move |_| async move {
                                    if confirm("Riassocia Minutes", format!("Verifica il progetto originale sulla base {} e abilita la decisione per questa sessione. La consegna richiede una conferma separata.", project.base)).await {
                                        submit.call(Action::Reassociate(project));
                                    }
                                },
                                "Riassocia il progetto originale"
                            }
                        }
                        if data.status == MinutesStatus::Registered {
                            MinutesStart { busy, checks_available,
                                start: move |_| submit.call(Action::Start(project))
                            }
                        }
                        if data.status==MinutesStatus::Registered || data.offline_recovery {
                            if checks_available && forgecrade_application::T3Diagnostic::SUPPORTED {
                                button {r#type:"button",class:"btn",disabled:busy,onclick:move |_|{
                                    spawn(async move{
                                        if confirm("Autorizza Minutes T3 offline","Due turni isolati senza rete in 5 minuti. L’autore modifica solo i due file della fixture. Il revisore verifica il candidato prima della tua decisione.".into()).await
                                        && let Some(bundle)=crate::projects::choose_directory("Seleziona T3 Code 0.1.16 per Minutes").await{
                                            submit.call(Action::Offline(project,bundle));
                                        }
                                    });
                                },if data.offline_recovery {"Riconcilia Minutes T3 offline"} else {"Avvia Minutes T3 offline"}}
                            }
                        }
                    }
                    if data.status == MinutesStatus::Empty {
                        button { class: "btn accent action-start", r#type: "button", disabled: busy,
                            onclick: move |_| submit.call(Action::Register),
                            "Crea e registra Minutes"
                        }
                    }
                    if data.draft_changed {
                        p { class: "notice warning", "Il contenuto originale è cambiato dopo la registrazione." }
                    }
                    if let Some(evidence) = &data.evidence {
                        ShaLine { value: evidence.candidate.to_string(), label: "SHA candidato" }
                        p { "Exit {evidence.exit} · {evidence.output}" }
                        details {
                            summary { "Diff del modulo e del test" }
                            pre { class: "diff evidence", "{evidence.diff}" }
                        }
                    }
                    if let Some(veto) = data.veto {
                        ShaLine { value: veto.sha.to_string(), label: "SHA della review" }
                        p { class: "notice warning",
                            "Review respinta"
                            if let Some(reason) = veto.reason {
                                " · {reason.as_str()} · {reason.description()}"
                            }
                        }
                    }
                    if expiry.is_some() || matches!(data.status, MinutesStatus::Expired | MinutesStatus::Invalidated | MinutesStatus::Paused) {
                        {crate::visual::gate_notice(gate_focus, if expiry.is_some() {"Approvazione scaduta"} else {status_label(data.status).0})}
                    }
                    if let Some(gate) = data.gate.filter(|_| expiry.is_none()) {
                        div { class: "gate-summary",
                            div { class: "eyebrow active", Icon { glyph: Glyph::Shield } "Consegna locale" }
                            code { "{minutes_profile::DESTINATION}" }
                            if data.status == MinutesStatus::Review && !busy {
                                div { class: "actions",
                                    onfocusin: move |_| gate_focus.set(true),
                                    onfocusout: move |_| gate_focus.set(false),
                                    MinutesApprove { checks_available, approve: move |_| async move {
                                        if confirm("Approva consegna locale", format!("Destinazione {}\nCandidato {}\nRischio locale.", minutes_profile::DESTINATION, gate.candidate)).await {
                                            submit.call(Action::Decide(gate, Choice::Approve));
                                        }
                                    } }
                                    button {
                                        class: "btn outline", r#type: "button",
                                        onclick: move |_| async move {
                                            if confirm("Rifiuta consegna", format!("Rifiutare il candidato {}?", gate.candidate)).await {
                                                submit.call(Action::Decide(gate, Choice::Reject));
                                            }
                                        },
                                        "Rifiuta consegna"
                                    }
                                }
                            }
                        }
                    }
                    if matches!(data.status, MinutesStatus::Uncertain | MinutesStatus::Paused) {
                        button { r#type: "button", class: "btn outline action-start", disabled: busy,
                            onclick: move |_| submit.call(Action::Read),
                            "Verifica consegna"
                        }
                    }
                } else if failure.read().is_none() {
                    p { class: "muted", role: "status", "Apertura del registro locale…" }
                }
            }
        }
    }
}

const fn status_label(status: MinutesStatus) -> (&'static str, &'static str) {
    match status {
        MinutesStatus::Empty => ("Da registrare", "muted"),
        MinutesStatus::Registered => ("Pronto", "positive"),
        MinutesStatus::Running => ("In esecuzione", "blue"),
        MinutesStatus::Paused => ("Da riconciliare", "warning"),
        MinutesStatus::Failed => ("Verifica non superata", "bad"),
        MinutesStatus::Review => ("In attesa di approvazione", "warning"),
        MinutesStatus::Expired => ("Approvazione scaduta", "warning"),
        MinutesStatus::Invalidated => ("Approvazione sospesa", "warning"),
        MinutesStatus::Rejected => ("Consegna rifiutata", "bad"),
        MinutesStatus::Delivered => ("Consegnato nella ref locale", "positive"),
        MinutesStatus::Uncertain => ("Decisione registrata · Consegna da verificare", "warning"),
    }
}

#[component]
fn MinutesStart(busy: bool, checks_available: bool, start: EventHandler<()>) -> Element {
    rsx! {
        button { class: "btn accent action-start", r#type: "button",
            disabled: busy || !checks_available,
            onclick: move |_| start.call(()),
            "Avvia Minutes con peer locale"
        }
        if !checks_available {
            p { role: "status", class: "notice warning", "Avvio non disponibile. I controlli isolati richiesti da Minutes non sono disponibili su questo sistema." }
        }
    }
}

#[component]
fn MinutesApprove(checks_available: bool, approve: EventHandler<()>) -> Element {
    rsx! {
        button { class: "btn accent", r#type: "button", disabled: !checks_available,
            onclick: move |_| approve.call(()), "Approva consegna locale"
        }
        if !checks_available {
            p { role: "status", class: "notice warning", "Consegna non disponibile. Per approvare occorre ripetere i controlli isolati." }
        }
    }
}

fn expiry_focus(now: Option<u64>, expires_at: u64, focused: bool) -> Option<bool> {
    now.is_none_or(|time| time >= expires_at).then_some(focused)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approval_requires_checks_even_for_a_persisted_gate() {
        for available in [true, false] {
            let mut dom = VirtualDom::new_with_props(
                |available| rsx! { MinutesApprove { checks_available: available, approve: |_| {} } },
                available,
            );
            dom.rebuild_in_place();
            let html = dioxus_ssr::render(&dom);
            assert_eq!(html.contains("disabled"), !available);
            assert_eq!(html.contains("Consegna non disponibile"), !available);
        }
    }

    #[test]
    fn expiry_transfers_only_focus_inside_the_gate() {
        for focused in [false, true] {
            assert_eq!(expiry_focus(Some(9), 10, focused), None);
            assert_eq!(expiry_focus(Some(10), 10, focused), Some(focused));
        }
    }

    #[test]
    fn start_explains_unavailable_checks_and_disables_during_work() {
        for (busy, checks_available) in [(false, true), (true, true), (false, false)] {
            let mut dom = VirtualDom::new_with_props(
                |(busy, checks_available)| {
                    rsx! {
                        MinutesStart { busy, checks_available, start: |_| {} }
                    }
                },
                (busy, checks_available),
            );
            dom.rebuild_in_place();
            let markup = dioxus_ssr::render(&dom);
            assert_eq!(markup.contains("disabled"), busy || !checks_available);
            assert_eq!(markup.contains("Avvio non disponibile"), !checks_available);
        }
    }
}
