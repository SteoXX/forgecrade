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
                    if T3Diagnostic::SUPPORTED {
                        StockCheck { client, working }
                    }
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

#[component]
fn StockCheck(client: Signal<Option<Client>>, mut working: Signal<bool>) -> Element {
    let mut prepared = use_signal(|| None::<forgecrade_application::StockDiagnostic>);
    let mut job = use_signal(|| None::<T3Diagnostic>);
    let mut result = use_signal(|| None::<Result<(), OfflineFailure>>);
    let mut initializing = use_signal(|| false);
    let mut stopping = use_signal(|| false);
    rsx! {
        h2 { "Codex 0.177.1 · verifica offline" }
        p { "Controlla il binario e il suo helper. L’avvio richiede conferma e usa una home temporanea, senza rete, account o accesso ai progetti." }
        if prepared.read().is_some() {
            p { class:"notice", role:"status", "File verificati. Autorizzi una sola inizializzazione stdio a zero turni e il successivo arresto?" }
            button { class:"btn accent", r#type:"button", onclick: move |_| {
                let Some(image) = prepared.write().take() else { return; };
                initializing.set(true);
                spawn(async move {
                    result.set(Some(image.initialize().await));
                    initializing.set(false);
                    stopping.set(false);
                    job.set(None);
                    working.set(false);
                });
            }, "Autorizza verifica Codex" }
        } else if job.read().is_some() {
            p {role:"status", class:"notice",
                if stopping() {"Arresto in corso…"} else if initializing() {"Verifica della configurazione e arresto…"} else {"Controllo dei file in corso…"}
            }
        } else {
            button { class:"btn outline", r#type:"button", disabled: working() || client.read().is_none(), onclick: move |_| {
                if *working.peek() {return;}
                let Some(handle) = client.peek().clone() else { return; };
                working.set(true);
                result.set(None);
                spawn(async move {
                    if let Some(bin) = choose_directory("Seleziona la cartella bin di Codex").await {
                        let check = handle.t3_diagnostic();
                        job.set(Some(check.clone()));
                        match check.prepare_stock(bin).await {
                            Ok(image) => {prepared.set(Some(image)); return;}
                            Err(error) => result.set(Some(Err(error))),
                        }
                    }
                    stopping.set(false);
                    job.set(None);
                    working.set(false);
                });
            }, "Prepara Codex" }
        }
        if job.read().is_some() {
            button { class:"btn outline", r#type:"button", disabled:stopping(), onclick: move |_| {
                if let Some(check) = job.peek().as_ref() {check.cancel();}
                if prepared.write().take().is_some() {
                    job.set(None);
                    working.set(false);
                    result.set(None);
                } else {stopping.set(true);}
            }, "Annulla verifica Codex" }
        }
        if let Some(outcome) = result() {
            match outcome {
                Ok(()) => rsx! {p {class:"notice positive", role:"status", "Codex verificato e arrestato · 0 turni. Nessun workflow abilitato."}},
                Err(error) => rsx! {p {class:"notice warning",role:"alert",
                    if error.code == "cancelled" {"Verifica Codex annullata."}
                    else if error.stage == OfflineStage::Shutdown {"Arresto di Codex non confermato."}
                    else {"Verifica Codex non riuscita. Controlla la versione, la cartella bin e il supporto all’isolamento. "}
                    code {"{error.code}"}
                }}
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
