//! Private executable for the networkless T3 fixture.

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os();
    let Some(program) = args.next() else {
        return std::process::ExitCode::FAILURE;
    };
    match forgecrade_t3::offline_sidecar(args.collect(), std::path::Path::new(&program)).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
