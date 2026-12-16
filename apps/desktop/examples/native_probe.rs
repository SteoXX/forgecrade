//! Non-packaged native qualification window. Reports only fixed DOM observations.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
#[path = "../src/main.rs"]
mod window;
#[cfg(target_os = "linux")]
use dioxus::prelude::*;
#[cfg(target_os = "linux")]
use window::*;

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(mode) = std::env::args().nth(1) else {
        return Ok(window::main()?);
    };
    let runtime = tokio::runtime::Runtime::new()?;
    let (sender, mut lost) = tokio::sync::mpsc::channel(1);
    let initial = match mode.as_str() {
        "catalog-loss" | "catalog-restart" => {
            let root = std::env::current_dir()?;
            let directory = root.clone();
            let client = runtime.block_on(forgecrade_pilot::CatalogWindow::connect(
                directory,
                (mode == "catalog-loss").then_some(sender),
            ))?;
            runtime.spawn(async move {
                if lost.recv().await.is_some() {
                    return tokio::fs::write(root.join("lost"), []).await;
                }
                Ok(())
            });
            Some(client)
        }
        "resume" => {
            let root = std::env::current_dir()?;
            Some(
                runtime.block_on(forgecrade_application::Client::open_observed(
                    root.join("data/forgecrade/state"),
                    Some(std::sync::Arc::new(move |_| {
                        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
                        while !root.join("resume-release").is_file()
                            && std::time::Instant::now() < until
                        {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                    })),
                ))?,
            )
        }
        "stock" | "consent" | "invoice" | "inbox" | "history" | "minutes" | "planning"
        | "restore" | "atlas" => None,
        _ => return Err("unsupported scenario".into()),
    };
    window::launch(Probe, initial)?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[component]
fn Probe() -> Element {
    let _ = use_future(|| async {
        let code = include_str!("native_probe.js").replace(
            "/*restore*/false",
            if std::env::args().nth(1).as_deref() == Some("restore") {
                "true"
            } else {
                "false"
            },
        );
        let code = code.replace(
            "/*inbox*/false",
            if std::env::args().nth(1).as_deref() == Some("inbox") {
                "true"
            } else {
                "false"
            },
        );
        let code = code.replace(
            "/*consent*/false",
            if std::env::args().nth(1).as_deref() == Some("consent") {
                "true"
            } else {
                "false"
            },
        );
        let code = code.replace(
            "/*catalog*/false",
            if std::env::args().nth(1).as_deref() == Some("catalog-loss") {
                "true"
            } else {
                "false"
            },
        );
        let code = code.replace(
            "/*stock*/false",
            if std::env::args().nth(1).as_deref() == Some("stock") {
                "true"
            } else {
                "false"
            },
        );
        let mut observer = document::eval(&code);
        while let Ok(stage) = observer.recv::<String>().await {
            if matches!(
                stage.as_str(),
                "review"
                    | "stock-preparing"
                    | "stock-error"
                    | "stock-discarded"
                    | "stock-tab"
                    | "stock-choose"
                    | "stock-consent"
                    | "stock-ready"
                    | "register-library"
                    | "save-library"
                    | "start-library"
                    | "compose-library"
                    | "launch-library"
                    | "authorize-invoice"
                    | "authorize-minutes"
                    | "invoice-ready"
                    | "invoice-confirm"
                    | "uncertain"
                    | "recovered"
                    | "expired"
                    | "withdrawn"
                    | "outside"
                    | "historical"
                    | "retry"
                    | "settled"
                    | "advanced"
                    | "atlas-title"
                    | "atlas-ready"
                    | "atlas-next"
                    | "atlas-approve"
                    | "atlas-reject"
                    | "atlas-outcome"
                    | "archive"
                    | "restore"
                    | "restored"
                    | "quota"
                    | "limited"
                    | "cancel"
                    | "consent"
                    | "choose"
                    | "proposed"
                    | "resume-invoice"
                    | "reserved"
                    | "cancelling"
                    | "revoked"
                    | "row"
                    | "returned"
                    | "cancelled"
            ) {
                tokio::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(stage)
                    .await?;
            }
        }
        Ok::<(), std::io::Error>(())
    });
    rsx! { App {} }
}
