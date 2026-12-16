//! Commands for the explicitly authorized offline Coda fixture.

#![forbid(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write, stdout};
use std::path::Path;
use std::process::ExitCode;

use forgecrade_coda::{
    CodaCase, coda_inputs, execute, reconcile, sealed_check, seed_coda, status, stop,
};
use forgecrade_preview::{
    CheckStatus, ContextPacket, Digest, ExecutionStatus, ExecutionTape, GitSha, Plan, PreviewId,
    PreviewKey, Refusal, Response, Result, canonical_digest, canonical_json,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [command, request] = args.as_slice()
        && command == "--qa-worker"
    {
        return if forgecrade_coda::serve_qa_worker(Path::new(request)).await {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let result = run(&args).await.or_else(|reason| {
        output(
            &Response::Refusal {
                reason,
                receipt: None,
            },
            if reason == Refusal::JournalBusy {
                75
            } else {
                2
            },
        )
    });
    match result {
        Ok((text, exit)) if writeln!(stdout().lock(), "{text}").is_ok() => ExitCode::from(exit),
        _ => ExitCode::FAILURE,
    }
}

async fn run(args: &[OsString]) -> Result<(String, u8)> {
    let (command, args) = args.split_first().ok_or(Refusal::InvalidInput)?;
    match (string(command)?, args) {
        ("generate", [case, destination]) => {
            let case = CodaCase::try_from(string(case)?)?;
            let sha = seed_coda(Path::new(destination))?;
            output(
                &serde_json::json!({ "version": 1, "caseId": case, "baseSha": sha }),
                0,
            )
        }
        ("dag-input", [case, run, revision, project]) => {
            let case = CodaCase::try_from(string(case)?)?;
            let project = PreviewId::try_from(string(project)?)?;
            output(&coda_inputs(case, &key(run, revision)?, &project).await?, 0)
        }
        ("dag-proposal", [case, repo, context]) => proposal(
            CodaCase::try_from(string(case)?)?,
            Path::new(repo),
            Path::new(context),
        ),
        ("plan-run", [state, projects, run, revision, digest, tape]) => {
            let cancel = CancellationToken::new();
            let listener = listen(cancel.clone());
            let result = execute(
                Path::new(state),
                Path::new(projects),
                &key(run, revision)?,
                &Digest::try_from(string(digest)?)?,
                ExecutionTape::from_file(Path::new(tape))?,
                cancel,
            )
            .await;
            listener.abort();
            let result = result?;
            output(&result, execution_exit(result.status))
        }
        ("plan-run-status", [state, run, revision]) => {
            let result = status(Path::new(state), &key(run, revision)?).await?;
            output(&result, execution_exit(result.status))
        }
        ("plan-run-stop", [state, run, revision]) => {
            let result = stop(Path::new(state), &key(run, revision)?).await?;
            output(&result, execution_exit(result.status))
        }
        ("plan-run-reconcile", [state, run, revision, projects]) => {
            let result =
                reconcile(Path::new(state), Path::new(projects), &key(run, revision)?).await?;
            output(&result, execution_exit(result.status))
        }
        ("sealed", [case, repo, sha]) => {
            let cancel = CancellationToken::new();
            let listener = listen(cancel.clone());
            let result = sealed_check(
                CodaCase::try_from(string(case)?)?,
                Path::new(repo),
                &GitSha::try_from(string(sha)?)?,
                cancel,
            )
            .await;
            listener.abort();
            let result = result?;
            let exit = match result.status {
                CheckStatus::Pass => 0,
                CheckStatus::Fail => 1,
                CheckStatus::Timeout => 124,
                CheckStatus::Error | CheckStatus::Skipped => 2,
            };
            output(&result, exit)
        }
        _ => Err(Refusal::InvalidInput),
    }
}

fn proposal(case: CodaCase, path: &Path, context: &Path) -> Result<(String, u8)> {
    let metadata = std::fs::symlink_metadata(context).map_err(|_| Refusal::InvalidInput)?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return Err(Refusal::InvalidInput);
    }
    let file = std::fs::File::open(context).map_err(|_| Refusal::InvalidInput)?;
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::InvalidInput)?;
    if bytes.len() > 64 * 1024 {
        return Err(Refusal::InvalidInput);
    }
    let packet: ContextPacket =
        serde_json::from_slice(&bytes).map_err(|_| Refusal::InvalidInput)?;
    let (case_id, nodes, tape) = match case {
        CodaCase::Q1 => (
            "q1",
            include_str!("../tests/fixtures/q1-nodes.json"),
            include_str!("../tests/fixtures/q1-tape.json"),
        ),
        CodaCase::Q2 => (
            "q2",
            include_str!("../tests/fixtures/q2-nodes.json"),
            include_str!("../tests/fixtures/q2-tape.json"),
        ),
    };
    if packet.context.case.case_id.as_str() != case_id
        || packet.context.case.base_sha.as_str() != "4cdd925db90822d92c7e1d12800a21e671c6b4d6"
        || packet.context_digest != canonical_digest(&packet.context)?
    {
        return Err(Refusal::ContextMismatch);
    }
    let repo =
        forgecrade_git::Repository::inspect(path).map_err(|_| Refusal::RepositoryUnavailable)?;
    let sha = repo
        .head("main")
        .map_err(|_| Refusal::RepositoryUnavailable)?;
    if packet.context.case.base_sha.as_str() != sha {
        return Err(Refusal::BaseDrift);
    }
    let files = packet
        .context
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();
    let contents = repo
        .read_exact_snapshot(&sha, &files)
        .map_err(|_| Refusal::FileScope)?;
    if !contents
        .iter()
        .zip(&packet.context.files)
        .all(|(bytes, item)| Digest::from_bytes(bytes) == item.digest)
    {
        return Err(Refusal::FileScope);
    }
    let nodes = serde_json::from_str(nodes).map_err(|_| Refusal::InvalidReply)?;
    let plan = Plan::propose(&packet.context, packet.context.limits, nodes);
    let tape: ExecutionTape = serde_json::from_str(tape).map_err(|_| Refusal::InvalidReply)?;
    tape.validate_for(&plan)?;
    let reply = serde_json::json!({
        "version": 1,
        "kind": "proposal",
        "contextDigest": packet.context_digest,
        "plan": plan,
    });
    output(&serde_json::json!({ "reply": reply, "tape": tape }), 0)
}

fn listen(token: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            token.cancel();
        }
    })
}

fn key(run: &OsStr, revision: &OsStr) -> Result<PreviewKey> {
    let raw = string(revision)?;
    let revision = raw.parse::<u64>().map_err(|_| Refusal::InvalidInput)?;
    if revision == 0 || revision > 9_007_199_254_740_991 || revision.to_string() != raw {
        return Err(Refusal::InvalidInput);
    }
    Ok(PreviewKey {
        run_id: PreviewId::try_from(string(run)?)?,
        revision,
    })
}

fn string(value: &OsStr) -> Result<&str> {
    value
        .to_str()
        .filter(|value| !value.is_empty())
        .ok_or(Refusal::InvalidInput)
}

fn output<T: Serialize>(value: &T, code: u8) -> Result<(String, u8)> {
    canonical_json(value).map(|body| (body, code))
}

fn execution_exit(status: ExecutionStatus) -> u8 {
    if matches!(status, ExecutionStatus::Paused | ExecutionStatus::Failed) {
        2
    } else {
        0
    }
}
