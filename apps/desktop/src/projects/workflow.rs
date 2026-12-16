//! Text workflow evidence and decision controls bound to exact candidate SHAs.

use dioxus::prelude::*;
use forgecrade_application::{
    ApprovalPhase, AttemptRecord, CandidateReview, Choice, Client, Command, Confirmation,
    PlanningIssue, ProjectId, RunId, Sha, WorkGate, WorkHold, WorkMode, WorkPlan, WorkTask,
    WorkVerdict, Workflow, work_ref,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{ProjectMode, ShaLine};

/// One exact project and run lookup bound to the mounted workspace.
pub(crate) struct DiffRequest {
    pub(crate) project: ProjectId,
    pub(crate) run: RunId,
    pub(crate) reply: tokio::sync::oneshot::Sender<Option<CandidateReview>>,
}
use crate::visual::{Badge, Glyph, Icon};

pub(super) fn proposal(
    plan: &WorkPlan,
    can_launch: bool,
    run: RunId,
    confirmation: Option<Confirmation>,
    t3: bool,
    on_action: Callback<Command>,
) -> Element {
    let confirmed_label = confirmation.as_ref().map(|value| value.digest.to_string());
    let scoped = confirmation.clone().filter(|c| {
        t3 && forgecrade_application::T3Diagnostic::SUPPORTED
            && c.selection.supports_offline_roles()
    });
    let launch_label = if confirmation.is_some() {
        "Conferma digest e avvia"
    } else {
        "Avvia piano locale"
    };
    rsx! {
        section { class: "workflow-section", aria_label: "Piano di sviluppo",
            div { class: "between",
                h3 { Icon { glyph: Glyph::Workflow } "Piano proposto" }
                span { class: "eyebrow muted", "Planner v2 · {plan.parallel} worker · {plan.seconds} s" }
            }
            if let Some(binding) = &plan.binding {
                pre { class: "evidence", "Esempio richiesto\n{binding.selection.input:?} → {binding.selection.expected:?}" }
            }
            if let Some(digest) = confirmed_label {
                ShaLine { value: digest, label: "Digest del piano" }
            }
            ol { class: "plan-list",
                for node in &plan.nodes {
                    li { key: "{task_label(node.id)}",
                        b { "{task_label(node.id)}" }
                        span { class: "muted",
                            if node.needs.is_empty() {
                                "Dalla base"
                            } else {
                                "Dopo {node.needs.iter().map(|task| task_label(*task)).collect::<Vec<_>>().join(\" + \")}"
                            }
                        }
                        code { "{node.writes.iter().map(|file| file.as_str()).collect::<Vec<_>>().join(\", \")}" }
                    }
                }
            }
            if can_launch {
                if let Some(proof)=scoped {
                    button {class:"btn outline",r#type:"button", onclick:move |_|{
                        let proof=proof.clone();
                        spawn(async move{
                            if confirm("Conferma digest e autorizza Testo T3 offline",format!("Fino a nove tentativi complessivi, inclusi QA e due correzioni, senza rete. Solo copie isolate dei due file. Limite di 12 minuti. Digest {}",proof.digest)).await
                                && let Some(path)=super::choose_directory("Seleziona T3 Code 0.1.16 per Testo").await {
                                on_action.call(Command::LaunchOffline(run,proof,path));
                            }
                        });
                    },"Avvia i tre ruoli T3 offline"}
                }
                button {
                    class: "btn accent action-start", r#type: "button",
                    onclick: move |_| {
                        let command = confirmation.clone()
                            .map_or_else(|| Command::Launch(run), |proof| Command::ConfirmLaunch(run, proof));
                        on_action.call(command);
                    },
                    Icon { glyph: Glyph::Arrow } "{launch_label}"
                }
            }
        }
    }
}

pub(super) fn render(
    flow: &Workflow,
    run: RunId,
    base: Sha,
    disabled: bool,
    control_enabled: bool,
    source: (ProjectId, ProjectMode),
    on_action: Callback<Command>,
) -> Element {
    let (project, mode) = source;
    let (label, tone) = workflow_label(flow.phase);
    let mode_label = match flow.mode {
        WorkMode::Local => "Worker locali",
        WorkMode::Offline => "T3 offline · ruoli isolati",
        WorkMode::T3 => "T3 Code · storico in sola lettura",
    };
    rsx! {
        section { class: "workflow-section", aria_label: "Stato di esecuzione",
            div { class: "between",
                h3 { Icon { glyph: Glyph::Activity } "Esecuzione" }
                Badge { label, tone }
            }
            div { class: "actions muted meta",
                span { "{mode_label} · {flow.attempts.len()} tentativi prenotati" }
                ShaLine { value: base.to_string(), label: "Base" }
            }
            if let Some(reason) = flow.reason() {
                p { class: "notice warning", "{hold_label(reason)}" }
            }
            if flow.mode!=WorkMode::T3 && matches!(flow.phase, ApprovalPhase::Running) {
                button {
                    r#type: "button", class: "btn outline action-start",
                    disabled: !control_enabled,
                    onclick: move |_| on_action.call(Command::Pause(run)),
                    "Sospendi senza reinvio"
                }
            }
            if let Some(gate) = flow.gate() {
                div { class: "gate-summary",
                    div { class: "eyebrow active", Icon { glyph: Glyph::Shield } "Integrazione locale" }
                    b { "{work_ref(run)}" }
                    ShaLine { value: gate.candidate.to_string(), label: "Candidato" }
                    if flow.phase == ApprovalPhase::Gate(gate) {
                        Candidate {
                            key: "{gate.id}",
                            project,
                            run,
                            gate,
                            mode,
                            disabled: disabled || flow.mode==WorkMode::T3,
                            on_action,
                        }
                    }
                }
            }
            Attempts { items: flow.attempts.clone() }
        }
    }
}

#[component]
fn Candidate(
    project: ProjectId,
    run: RunId,
    gate: WorkGate,
    mode: ProjectMode,
    disabled: bool,
    on_action: Callback<Command>,
) -> Element {
    let standard = match mode {
        ProjectMode::Standard => try_consume_context::<Signal<Option<Client>>>(),
        ProjectMode::Pilot(_) => None,
    };
    let mut gate_focus = use_signal(|| false);
    let mut diff = use_signal(DiffState::default);
    let mut clock = use_signal(now);
    let _ = use_future(move || async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            clock.set(now());
        }
    });
    let expired = clock().is_none_or(|current| current >= gate.expires_at);
    let remaining = clock().map_or(0, |time| {
        gate.expires_at.saturating_sub(time).div_ceil(1000)
    });
    let valid = matches!(
        *diff.read(),
        DiffState::Ready(CandidateReview {
            can_publish: true,
            ..
        })
    );
    rsx! {
        div { class: "candidate",
            if expired { {crate::visual::gate_notice(gate_focus, "Approvazione scaduta")} } else { p { class: "muted", "Scadenza tra {remaining / 60}m {remaining % 60}s" } }
            button {
                r#type: "button", class: "btn outline action-start",
                disabled: matches!(*diff.read(), DiffState::Checking),
                onclick: move |_| async move {
                    diff.set(DiffState::Checking);
                    let result = match mode {
                        ProjectMode::Pilot(reader) => {
                            let (reply, result) = tokio::sync::oneshot::channel();
                            reader.call(DiffRequest { project, run, reply });
                            result.await.ok().flatten()
                        }
                        ProjectMode::Standard => {
                            let client = standard.and_then(|source| source.peek().clone());
                            match client {
                                Some(client) => client.candidate_review(project, run).await.ok().flatten(),
                                None => None,
                            }
                        }
                    };
                    diff.set(result.map_or(DiffState::Unavailable, DiffState::Ready));
                },
                Icon { glyph: Glyph::File } "Diff del candidato"
            }
            match &*diff.read() {
                DiffState::Closed => rsx! {},
                DiffState::Checking => rsx! { p { role: "status", "Verifica dell'evidenza Git…" } },
                DiffState::Unavailable => rsx! { p { class: "notice warning", role: "alert", "Diff non verificabile. L'approvazione resta sospesa." } },
                DiffState::Ready(review) => rsx! {
                    if !review.can_publish {
                        p { role: "status", class: "notice warning", "Worktree storico in sola lettura. La pubblicazione non è autorizzata." }
                    }
                    details { open: true,
                        summary { "Modifiche del candidato verificato" }
                        pre { class: "diff evidence", "{review.diff}" }
                    }
                },
            }
            if !disabled && !expired {
                div { class: "actions",
                    onfocusin: move |_| gate_focus.set(true),
                    onfocusout: move |_| gate_focus.set(false),
                    button {
                        r#type: "button", class: "btn accent",
                        disabled: !valid,
                        onclick: move |_| async move {
                            let confirmed = confirm(
                                "Integra nella ref locale",
                                format!("Destinazione {}\nCandidato {}\nRischio locale. Confermi l'integrazione?", work_ref(run), gate.candidate),
                            ).await;
                            if confirmed {
                                on_action.call(Command::Decide(run, gate, Choice::Approve));
                            }
                        },
                        Icon { glyph: Glyph::Shield } "Integra nella ref locale"
                    }
                    button {
                        r#type: "button", class: "btn outline",
                        onclick: move |_| async move {
                            if confirm("Rifiuta integrazione", format!("Rifiutare la consegna locale del candidato {}?", gate.candidate)).await {
                                on_action.call(Command::Decide(run, gate, Choice::Reject));
                            }
                        },
                        "Rifiuta integrazione"
                    }
                }
            }
        }
    }
}

#[derive(Default)]
enum DiffState {
    #[default]
    Closed,
    Checking,
    Unavailable,
    Ready(CandidateReview),
}

#[component]
fn Attempts(items: Vec<AttemptRecord>) -> Element {
    let mut checks_only = use_signal(|| false);
    let checks_only_value = checks_only();
    rsx! {
        section { class: "attempts", aria_label: "Cronologia del lavoro",
            div { class: "between",
                h3 { Icon { glyph: Glyph::History } "Cronologia del lavoro" }
                div { class: "actions switches",
                    button { r#type: "button", aria_pressed: !checks_only_value, onclick: move |_| checks_only.set(false), "Tutti ({items.len()})" }
                    button { r#type: "button", aria_pressed: checks_only_value, onclick: move |_| checks_only.set(true), "Verifiche" }
                }
            }
            if items.is_empty() {
                p { class: "muted", "Nessun tentativo registrato." }
            }
            ol { class: "audit-list",
                for item in items.iter().filter(|item| !checks_only_value || matches!(item.task, WorkTask::Qa | WorkTask::Review)) {
                    li { key: "{item.id}",
                        details {
                            summary {
                                "{task_label(item.task)} · Tentativo {item.number} · {item.outcome.as_ref().map_or(\"Riscontro in attesa\", |proof| verdict_label(proof.verdict))}"
                            }
                            ShaLine { value: item.input.to_string(), label: "SHA in ingresso" }
                            if let Some(proof) = &item.outcome {
                                ShaLine { value: proof.commit.to_string(), label: "SHA verificato" }
                                if let Some(exit) = proof.exit {
                                    p { "Exit {exit}" }
                                }
                                if let Some(duration) = proof.duration_ms {
                                    p { "Durata {duration} ms" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn confirm(title: &str, description: String) -> bool {
    let parent = dioxus::desktop::window();
    rfd::AsyncMessageDialog::new()
        .set_parent(&parent.window)
        .set_title(title)
        .set_description(description)
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        .await
        == rfd::MessageDialogResult::Yes
}

pub(crate) fn now() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

const fn task_label(task: WorkTask) -> &'static str {
    match task {
        WorkTask::Trim => "Spazi esterni",
        WorkTask::Spaces => "Spazi",
        WorkTask::Upper => "Maiuscole",
        WorkTask::Lower => "Minuscole",
        WorkTask::Examples => "Test",
        WorkTask::Qa => "QA",
        WorkTask::Review => "Review",
    }
}

const fn verdict_label(verdict: WorkVerdict) -> &'static str {
    match verdict {
        WorkVerdict::Written => "Commit verificato",
        WorkVerdict::Passed => "Test superati",
        WorkVerdict::Logic => "Requisito non soddisfatto",
        WorkVerdict::TestFault => "Correzione dei test richiesta",
        WorkVerdict::Approved => "Approvato",
        WorkVerdict::Rejected => "Veto del reviewer",
    }
}

const fn workflow_label(phase: ApprovalPhase) -> (&'static str, &'static str) {
    match phase {
        ApprovalPhase::Running => ("In esecuzione", "blue"),
        ApprovalPhase::Gate(_) => ("Decisione richiesta", "warning"),
        ApprovalPhase::Approved(_) => ("Consegna in verifica", "blue"),
        ApprovalPhase::Rejected(_) => ("Integrazione rifiutata", "bad"),
        ApprovalPhase::DeliveryUncertain(_) => ("Consegna da verificare", "warning"),
        ApprovalPhase::Paused { .. } => ("Sospeso", "warning"),
        ApprovalPhase::Delivered(_) => ("Consegnato nella ref locale", "positive"),
    }
}

const fn hold_label(reason: WorkHold) -> &'static str {
    match reason {
        WorkHold::Ambiguous => "Esito incerto. Verifica le evidenze prima di proseguire.",
        WorkHold::RateLimit => "Limite di frequenza raggiunto.",
        WorkHold::Quota => "Quota esaurita.",
        WorkHold::Timeout => "Tempo massimo raggiunto.",
        WorkHold::Auth => "Autenticazione non disponibile.",
        WorkHold::Provider => "Provider non disponibile.",
        WorkHold::Conflict => "Conflitto. Le evidenze restano disponibili.",
        WorkHold::Stopping => "Arresto richiesto. In attesa della terminazione.",
        WorkHold::Stopped => "Sospensione registrata.",
        WorkHold::Exhausted => "Budget delle correzioni esaurito.",
        WorkHold::Expired => "Approvazione scaduta.",
        WorkHold::Rejected => "Veto del reviewer.",
        WorkHold::Qa => "QA non superata.",
        WorkHold::QaAcceptance => "Accettazione non verificata.",
        WorkHold::QaGenerated => "Test del candidato non verificati.",
    }
}

pub(super) const fn planning_issue(issue: PlanningIssue) -> &'static str {
    match issue {
        PlanningIssue::Unclear => "Serve un chiarimento per proporre il piano.",
        PlanningIssue::Scope => "Richiesta fuori dall'ambito autorizzato.",
        PlanningIssue::Example => "Manca un esempio coerente con le modifiche.",
        PlanningIssue::Source => "Sorgenti non verificati sulla base autorizzata.",
        PlanningIssue::Unconfirmed => {
            "Esito incerto. Controlla il registro prima di un nuovo invio."
        }
        PlanningIssue::Mismatch => "La proposta non coincide con la richiesta autorizzata.",
        PlanningIssue::RateLimit => "Limite di frequenza raggiunto.",
        PlanningIssue::Quota => "Quota esaurita.",
        PlanningIssue::Timeout => "Tempo massimo della pianificazione raggiunto.",
        PlanningIssue::Auth => "Autenticazione non disponibile.",
        PlanningIssue::Provider => "Provider non disponibile.",
        PlanningIssue::Cancelled => "Tentativo annullato.",
    }
}
