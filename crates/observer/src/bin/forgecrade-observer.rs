#[cfg(target_os = "linux")]
mod entry {
    use forgecrade_observer::{ObserverReport, ObserverRequest, observe_worker};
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
        if args == ["--help"] {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        let Some(request) = request(&args) else {
            eprintln!("{USAGE}");
            return ExitCode::from(1);
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        tokio::select! {
            report = observe_worker(&request, cancel.clone()) => emit(&report),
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
