use std::{io::Write, path::Path};

use forgecrade_application::Choice;
use forgecrade_pilot::{Pilot, benchmark, scale};
use serde::Serialize;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if let Err(error) = run().await {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let names = args.first().and_then(|command| command.to_str());
    match (names, &args[..]) {
        (Some("init"), [_, path]) => print(Pilot::initialize(Path::new(path))?)?,
        (Some("audit"), [_, path]) => print(Pilot::audit(Path::new(path))?)?,
        (Some("run"), [_, path]) => {
            let path = Path::new(path);
            let pilot = Pilot::open(path.to_path_buf()).await?;
            pilot.run_trial().await?;
            print(Pilot::audit(path)?)?;
        }
        (Some("check"), [_, path]) => check(Path::new(path)).await?,
        (Some("drain"), [_, path]) => print(Pilot::drain(Path::new(path).to_path_buf()).await?)?,
        (Some("decide"), [_, path, sha, decision]) => {
            let path = Path::new(path);
            let sha = sha.to_str().ok_or("invalid candidate SHA")?.parse()?;
            let choice = match decision.to_str() {
                Some("approve") => Choice::Approve,
                Some("reject") => Choice::Reject,
                _ => return Err("decision must be approve or reject".into()),
            };
            let pilot = Pilot::open(path.to_path_buf()).await?;
            pilot.decide(sha, choice).await?;
            print(Pilot::audit(path)?)?;
        }
        (Some("snapshot"), [_, path]) => {
            let pilot = Pilot::open(Path::new(path).to_path_buf()).await?;
            print(pilot.snapshot_history().await?)?;
        }
        (Some("restore"), [_, path, digest]) => {
            let digest = digest.to_str().ok_or("invalid archive digest")?.parse()?;
            let pilot = Pilot::open(Path::new(path).to_path_buf()).await?;
            print(pilot.restore_history(digest).await?)?;
        }
        (Some("benchmark"), [_]) => print(benchmark().await?)?,
        (Some("scale"), [_]) => print(scale().await?)?,
        (Some("scale"), [_, flag]) if flag == "--offline" => {
            let comparison = forgecrade_pilot::scale_offline().await?;
            print(comparison.forge)?;
            print(comparison.solo)?;
        }
        (Some("seed-catalog"), [_, path]) => print(forgecrade_pilot::seed_catalog(Path::new(path))?)?,
        _ => return Err("Usage: forgecrade-pilot init|audit|run|check|drain <directory>, decide <directory> <sha> <approve|reject>, snapshot <directory>, restore <directory> <digest>, benchmark, scale [--offline] or seed-catalog <empty-directory>".into()),
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn check(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let pilot = Pilot::open(path.to_path_buf()).await?;
    let operation = pilot.check();
    tokio::pin!(operation);
    tokio::select! {
        outcome = &mut operation => { outcome?; }
        _ = interrupt.recv() => { operation.await?; }
        _ = terminate.recv() => { operation.await?; }
    }
    print(Pilot::audit(path)?)
}

#[cfg(not(target_os = "linux"))]
async fn check(_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    Err(forgecrade_pilot::PilotError::Unavailable.into())
}

fn print(value: impl Serialize) -> Result<(), Box<dyn std::error::Error>> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, &value)?;
    writeln!(out)?;
    Ok(())
}
