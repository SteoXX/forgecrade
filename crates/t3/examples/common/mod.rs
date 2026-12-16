//! Private executable for the networkless T3 fixture.

#[cfg(target_os = "linux")]
pub(super) fn run(limit: forgecrade_t3::StopCode) -> std::process::ExitCode {
    let mut args = std::env::args_os();
    let Some(program) = args.next() else {
        return std::process::ExitCode::FAILURE;
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return std::process::ExitCode::FAILURE;
    };
    let status = runtime.block_on(forgecrade_t3::fixture_sidecar(
        args.collect(),
        std::path::Path::new(&program),
        Some(limit),
    ));
    // A disconnected broker can close stdout while T3 still holds stdin
    // open. Tokio's blocking stdin worker must not delay process exit.
    runtime.shutdown_timeout(std::time::Duration::from_millis(50));
    if status.is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn run(_: forgecrade_t3::StopCode) -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
