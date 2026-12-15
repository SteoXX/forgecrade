//! Command-line fixture and maintenance entry points for the desktop preview engine.

#![forbid(unsafe_code)]

use std::{
    ffi::{OsStr, OsString},
    io::{Write, stdout},
    path::Path,
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

use forgecrade_preview::{
    Digest, JournalMode, PeerReply, PreviewId, PreviewInput, PreviewJournal, PreviewKey, Refusal,
    Response, Result, context, plan_preview,
};

const MAX_SAFE: u64 = 9_007_199_254_740_991;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let result = run(&args);
    let (encoded, exit) = match result {
        Ok(Output::Context(packet)) => (serde_json::to_string(&packet), 0),
        Ok(Output::Response(response)) => {
            let code = match response {
                Response::Refusal { reason, .. } => status(reason),
                _ => 0,
            };
            (serde_json::to_string(&response), code)
        }
        Err(reason) => (
            serde_json::to_string(&Response::Refusal {
                reason,
                receipt: None,
            }),
            status(reason),
        ),
    };
    match encoded {
        Ok(output) if writeln!(stdout().lock(), "{output}").is_ok() => ExitCode::from(exit),
        _ => ExitCode::from(1),
    }
}

fn status(reason: Refusal) -> u8 {
    if reason == Refusal::JournalBusy {
        75
    } else {
        2
    }
}

enum Output {
    Context(Box<forgecrade_preview::ContextPacket>),
    Response(Response),
}

impl From<Response> for Output {
    fn from(response: Response) -> Self {
        Self::Response(response)
    }
}

fn run(args: &[OsString]) -> Result<Output> {
    let (command, args) = args.split_first().ok_or(Refusal::InvalidInput)?;
    match (string(command)?, args) {
        ("plan-preview-context", [root, brief, manifest]) => {
            let input = PreviewInput::from_files(Path::new(brief), Path::new(manifest))?;
            let packet = context(Path::new(root), input)?;
            Ok(Output::Context(Box::new(packet)))
        }
        ("plan-preview", [state, root, brief, manifest, reply]) => {
            let root = Path::new(root);
            let input = PreviewInput::from_files(Path::new(brief), Path::new(manifest))?;
            let mut journal =
                PreviewJournal::open(Path::new(state), JournalMode::Create, Some(root))?;
            let reply = std::path::PathBuf::from(reply);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Refusal::PeerUnavailable)?;
            let response =
                runtime.block_on(plan_preview(&mut journal, root, input, move |_| {
                    std::future::ready(PeerReply::from_file(&reply))
                }))?;
            Ok(response.into())
        }
        (command @ ("plan-preview-read" | "plan-preview-status"), [state, run, revision]) => {
            let mut journal = PreviewJournal::open(Path::new(state), JournalMode::Read, None)?;
            Ok(journal
                .response(&key(run, revision)?, command == "plan-preview-status")?
                .into())
        }
        ("plan-preview-events", [state, run, after]) => {
            let mut journal = PreviewJournal::open(Path::new(state), JournalMode::Read, None)?;
            Ok(journal
                .events(&PreviewId::try_from(string(run)?)?, integer(after, true)?)?
                .into())
        }
        ("plan-preview-confirm", [state, root, run, revision, digest]) => {
            let key = key(run, revision)?;
            let digest = Digest::try_from(string(digest)?)?;
            let root = Path::new(root);
            let mut journal =
                PreviewJournal::open(Path::new(state), JournalMode::Confirm, Some(root))?;
            let at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Refusal::InvalidInput)?;
            let at = u64::try_from(at.as_millis()).map_err(|_| Refusal::InvalidInput)?;
            Ok(journal.confirm(root, &key, &digest, at)?.into())
        }
        _ => Err(Refusal::InvalidInput),
    }
}

fn key(run: &OsStr, revision: &OsStr) -> Result<PreviewKey> {
    Ok(PreviewKey {
        run_id: PreviewId::try_from(string(run)?)?,
        revision: integer(revision, false)?,
    })
}

fn integer(value: &OsStr, zero: bool) -> Result<u64> {
    let raw = string(value)?;
    let value = raw.parse::<u64>().map_err(|_| Refusal::InvalidInput)?;
    if value > MAX_SAFE || (!zero && value == 0) || value.to_string() != raw {
        Err(Refusal::InvalidInput)
    } else {
        Ok(value)
    }
}

fn string(value: &OsStr) -> Result<&str> {
    value
        .to_str()
        .filter(|value| !value.is_empty())
        .ok_or(Refusal::InvalidInput)
}
