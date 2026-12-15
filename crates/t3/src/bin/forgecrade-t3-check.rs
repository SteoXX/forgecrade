#![forbid(unsafe_code)]
//! Operator smoke test for the pinned T3 runtime and ForgeCrade's offline peer.

use std::{ffi::OsString, path::PathBuf, process::ExitCode};

use forgecrade_t3::{
    OfflineCheck, OfflineFailure as Failure, OfflineProfile as Profile, OfflineStage as Stage,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

const USAGE: &str = "Usage: forgecrade-t3-check --bundle <directory> [--profile all|m2|invoice] | --stock-bin <directory>";

struct Options {
    bundle: PathBuf,
    profiles: Vec<Profile>,
}

#[derive(Serialize)]
struct ProfileReport {
    profile: Profile,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    turns: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<Failure>,
}

#[derive(Serialize)]
struct Report {
    version: u8,
    status: &'static str,
    network: &'static str,
    bundle_release: &'static str,
    profiles: Vec<ProfileReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<Failure>,
}

impl Report {
    fn failure(failure: Failure) -> Self {
        Self {
            version: 1,
            status: "failed",
            network: "offline",
            bundle_release: "0.1.16",
            profiles: Vec::new(),
            failure: Some(failure),
        }
    }

    fn emit(&self, code: u8) -> ExitCode {
        use std::io::Write;
        let mut output = std::io::stdout().lock();
        if serde_json::to_writer(&mut output, self).is_err() || output.write_all(b"\n").is_err() {
            return ExitCode::FAILURE;
        }
        ExitCode::from(code)
    }
}

enum Invocation {
    Help,
    Run(Options),
    Stock(PathBuf),
}

fn parse<I: Iterator<Item = OsString>>(mut args: I) -> Result<Invocation, Failure> {
    let bad_args = || Failure {
        stage: Stage::Arguments,
        code: "invalid-arguments",
    };
    let mut bundle = None;
    let mut profiles = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h")
                if bundle.is_none() && profiles.is_none() && args.next().is_none() =>
            {
                return Ok(Invocation::Help);
            }
            Some("--stock-bin") if bundle.is_none() && profiles.is_none() => {
                let path = args.next().ok_or_else(bad_args)?;
                if path.is_empty()
                    || path.as_encoded_bytes().starts_with(b"-")
                    || args.next().is_some()
                {
                    return Err(bad_args());
                }
                return Ok(Invocation::Stock(path.into()));
            }
            Some("--bundle") if bundle.is_none() => {
                let path = args.next().ok_or_else(bad_args)?;
                if path.is_empty() || path.as_encoded_bytes().starts_with(b"-") {
                    return Err(bad_args());
                }
                bundle = Some(PathBuf::from(path));
            }
            Some("--profile") if profiles.is_none() => {
                profiles = Some(
                    match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
                        Some("all") => vec![Profile::M2, Profile::Invoice],
                        Some("m2") => vec![Profile::M2],
                        Some("invoice") => vec![Profile::Invoice],
                        _ => return Err(bad_args()),
                    },
                );
            }
            _ => return Err(bad_args()),
        }
    }
    Ok(Invocation::Run(Options {
        bundle: bundle.ok_or_else(bad_args)?,
        profiles: profiles.unwrap_or_else(|| vec![Profile::M2, Profile::Invoice]),
    }))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let invocation = match parse(std::env::args_os().skip(1)) {
        Ok(Invocation::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(other) => other,
        Err(failure) => return Report::failure(failure).emit(2),
    };
    let cancel = CancellationToken::new();
    let interrupt = cancel.clone();
    let task = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            interrupt.cancel();
        }
    });
    let options = match invocation {
        Invocation::Run(options) => options,
        Invocation::Stock(bin) => {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            let result = forgecrade_t3::check_stock_codex(bin, &cancel).await;
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            let result: Result<(), forgecrade_t3::ProviderError> = {
                let _ = bin;
                Err(forgecrade_t3::ProviderError::Unavailable)
            };
            task.abort();
            let report = serde_json::json!({"version":1,"network":"offline","profile":"stock-stdio","release":"0.177.1","turns":0,
                "status":if result.is_ok(){"passed"}else{"failed"},"failure":result.as_ref().err().map(ToString::to_string)});
            println!("{report}");
            return ExitCode::from(u8::from(result.is_err()));
        }
        Invocation::Help => return ExitCode::SUCCESS,
    };
    let checker = match OfflineCheck::prepare(options.bundle, &cancel).await {
        Ok(checker) => checker,
        Err(error) => {
            task.abort();
            return Report::failure(error).emit(1);
        }
    };
    let mut profiles = Vec::new();
    for profile in options.profiles {
        let (status, turns, failure) = match checker.run(profile, &cancel).await {
            Ok(turns) => ("passed", Some(turns), None),
            Err(error) => ("failed", None, Some(error)),
        };
        profiles.push(ProfileReport {
            profile,
            status,
            turns,
            failure,
        });
    }
    task.abort();
    let passed = profiles.iter().all(|profile| profile.failure.is_none());
    Report {
        version: 1,
        status: if passed { "passed" } else { "failed" },
        network: "offline",
        bundle_release: "0.1.16",
        profiles,
        failure: None,
    }
    .emit(u8::from(!passed))
}
