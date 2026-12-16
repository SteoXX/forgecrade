#[cfg(target_os = "linux")]
mod entry {
    use forgecrade_observer::{
        ObserverReport, ObserverRequest, OverlayRuntime, observe_worker,
        observe_worker_with_bundle, overlay_entry,
    };
    use std::{ffi::OsString, path::PathBuf, process::ExitCode};

    const USAGE: &str = "Usage: forgecrade-observer <state-directory> <projects-directory> <project-id> <run-id> <attempt-id>";

    fn request(args: &[OsString]) -> Option<ObserverRequest> {
        let [state, projects, project, run, attempt] = args else {
            return None;
        };
        Some(ObserverRequest {
            state_dir: PathBuf::from(state),
            projects_dir: PathBuf::from(projects),
            project: project.to_str()?.parse().ok()?,
            run: run.to_str()?.parse().ok()?,
            attempt: attempt.to_str()?.parse().ok()?,
        })
    }

    fn emit(report: &ObserverReport) -> ExitCode {
        match serde_json::to_string(report) {
            Ok(encoded) => {
                println!("{encoded}");
                ExitCode::from(report.exit_code())
            }
            Err(_) => ExitCode::from(1),
        }
    }

    #[tokio::main(flavor = "current_thread")]
    pub(super) async fn run() -> ExitCode {
        let args: Vec<_> = std::env::args_os().skip(1).take(6).collect();
        if let [option, workflow, key, sha] = args.as_slice()
            && option == "--internal-overlay-read"
        {
            if let (Some(key), Some(sha)) = (key.to_str(), sha.to_str())
                && let Some(result) = overlay_entry(workflow.into(), key, sha).await
            {
                println!("{result}");
                return ExitCode::SUCCESS;
            }
            return ExitCode::from(2);
        }
        if args == ["--help"] {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        let Some(request) = request(&args) else {
            eprintln!("{USAGE}");
            return ExitCode::from(1);
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let observe = async {
            if let Some(binary) = std::env::var_os("FORGECRADE_T3_BINARY") {
                let helper = tokio::task::spawn_blocking(|| {
                    std::env::current_exe().and_then(|exe| exe.canonicalize())
                })
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
                let configuration = OverlayRuntime {
                    t3_binary: binary.into(),
                    helper,
                };
                observe_worker_with_bundle(&request, &configuration, cancel.clone()).await
            } else {
                observe_worker(&request, cancel.clone()).await
            }
        };
        tokio::select! {
            report = observe => emit(&report),
            _ = tokio::signal::ctrl_c() => {
                cancel.cancel();
                emit(&observe_worker(&request, cancel).await)
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    entry::run()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("Worker observation requires Linux.");
    std::process::ExitCode::from(2)
}
