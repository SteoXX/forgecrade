//! User-selected, offline verification of the optional T3 runtime.

use crate::projects::choose_directory;
use crate::visual::{Glyph, Icon};
use dioxus::prelude::*;
use forgecrade_application::{Client, OfflineFailure, OfflineStage, OfflineSummary, T3Diagnostic};

fn advice(failure: OfflineFailure) -> &'static str {
    if failure.code == "cancelled" {
        return "Verifica annullata.";
    }
    match failure.stage {
        OfflineStage::Platform => "La verifica richiede Linux x86-64.",
        OfflineStage::Bundle | OfflineStage::Arguments => {
            "Scegli la cartella estratta del bundle T3 Code 0.1.16 per Linux x64."
        }
        OfflineStage::Sidecar => "Manca l’eseguibile forgecrade-t3-sidecar accanto al desktop.",
        OfflineStage::Launch | OfflineStage::Fixture => {
            "Controlla Git, Bubblewrap, i namespace utente e lo spazio temporaneo."
        }
        OfflineStage::Shutdown => "Non è stato possibile confermare l’arresto del runtime.",
        _ => {
            "Le prove dei turni o del riavvio sono incomplete. Verifica il runtime prima di proseguire."
        }
    }
}

#[component]
pub(crate) fn RuntimeCheck(client: Signal<Option<Client>>, mut working: Signal<bool>) -> Element {
    let mut diagnostic = use_signal(|| None::<T3Diagnostic>);
    let mut result = use_signal(|| None::<Result<OfflineSummary, OfflineFailure>>);
    let mut stopping = use_signal(|| false);
    let check = move |_| {
        if *working.peek() || !T3Diagnostic::SUPPORTED {
            return;
        }
        let Some(handle) = client.peek().clone() else {
            return;
        };
        working.set(true);
        spawn(async move {
            if let Some(bundle) = choose_directory("Seleziona il bundle T3 Code 0.1.16").await {
                let job = handle.t3_diagnostic();
                diagnostic.set(Some(job.clone()));
                result.set(None);
                let outcome = job.run(bundle).await;
                result.set(Some(outcome));
                diagnostic.set(None);
            }
            stopping.set(false);
            working.set(false);
        });
    };
    rsx! {
        section { class: "fixture", aria_label: "Verifica locale di T3 Code",
            div { class: "eyebrow active", Icon { glyph: Glyph::Terminal } "Fixture sintetiche · senza rete" }
            h1 { "T3 Code" }
            div { class: "panel fixture-board",
                aside {
                    div { class: "eyebrow muted", "Runtime esterno" }
                    h2 { "0.1.16 · Linux x64" }
                    p { class: "muted", "Il bundle resta sul computer. La verifica usa repository temporanei e un peer locale senza credenziali." }
                }
                div { class: "fixture-inspector",
                    h2 { "Verifica dei turni e del riavvio" }
                    p { "ForgeCrade controlla il digest del runtime, esegue M2 e Invoice Toy e verifica le ricevute dopo la riapertura di T3." }
                    if !T3Diagnostic::SUPPORTED {
                        p { class: "notice warning", "L’isolamento per questa prova è disponibile solo su Linux x86-64." }
                    } else if diagnostic.read().is_some() {
                        p { role: "status", class: "notice",
                            if stopping() { "Arresto dei processi in corso…" } else { "Verifica locale in corso…" }
                        }
                        div { class: "actions",
                            button {
                                class: "btn outline", r#type: "button", disabled: stopping(),
                                onclick: move |_| {
                                    if let Some(job) = diagnostic.peek().as_ref() {
                                        job.cancel();
                                        stopping.set(true);
                                    }
                                },
                                "Annulla verifica"
                            }
                        }
                    } else {
                        div { class: "actions",
                            button {
                                class: "btn accent", r#type: "button", disabled: working() || client.read().is_none(),
                                onclick: check,
                                Icon { glyph: Glyph::Folder } "Scegli il bundle e verifica"
                            }
                        }
                        if let Some(outcome) = result() {
                            {report(outcome)}
                        }
                    }
                }
            }
        }
    }
}

fn report(result: Result<OfflineSummary, OfflineFailure>) -> Element {
    match result {
        Ok(summary) => rsx! {
            p { class: "notice positive", role: "status", "Verifica completata · ricevute confermate dopo il riavvio" }
            dl { class: "metrics",
                div { dt { "Turni M2" } dd { "{summary.m2_turns}" } }
                div { dt { "Turni Invoice Toy" } dd { "{summary.invoice_turns}" } }
            }
        },
        Err(failure) => rsx! {
            p { class: "notice warning", role: "alert", "{advice(failure)} " code { "{failure.code}" } }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_unconfirmed_evidence_from_verified_turns() {
        let failed = dioxus_ssr::render_element(report(Err(OfflineFailure {
            stage: OfflineStage::Recovery,
            code: "incomplete",
        })));
        assert!(failed.contains("role=\"alert\""));
        assert!(!failed.contains("ricevute confermate"));
        let ok = dioxus_ssr::render_element(report(Ok(OfflineSummary {
            m2_turns: 1,
            invoice_turns: 4,
        })));
        assert!(ok.contains("ricevute confermate"));
        assert!(ok.contains(">1</dd>") && ok.contains(">4</dd>"));
    }
}
