//! Local operator commands for fixture decisions and verification.

#![forbid(unsafe_code)]

use std::{
    ffi::OsString,
    io::{self, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

use forgecrade_application::{
    AppError, AuditEvent, Client, Digest, FixtureDecision, FixtureProject, FixtureRun,
    FixtureStatus, FixtureTask,
};
use forgecrade_application::{InvoiceCommand, invoice};
use forgecrade_persistence::{BackupSummary, FixtureApproval};
use serde::Serialize;

const USAGE: &str = "ForgeCrade maintenance

Usage
  forgecrade-maintenance [--state-dir DIRECTORY] seed | plan
  forgecrade-maintenance [--state-dir DIRECTORY] plan-start | plan-control | plan-decision < request.json
  forgecrade-maintenance [--state-dir DIRECTORY] inspect
  forgecrade-maintenance [--state-dir DIRECTORY] decision < decision.json
  forgecrade-maintenance [--state-dir DIRECTORY] plan-audit
  forgecrade-maintenance [--state-dir DIRECTORY] backup-check
  forgecrade-maintenance [--state-dir DIRECTORY] snapshot local
  forgecrade-maintenance [--state-dir DIRECTORY] restore local DIGEST
";

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    HistoricalState,
    FullArchiveRequired,
    InvalidArchiveEvidence,
    InvalidInput,
    OutsideFixture,
    StateUnavailable,
    Busy,
    Storage,
    StaleDecision,
    EvidenceUnavailable,
    Uncertain,
}

impl From<AppError> for Refusal {
    fn from(error: AppError) -> Self {
        match error {
            AppError::InvalidArchiveEvidence => Self::InvalidArchiveEvidence,
            AppError::FullArchiveRequired => Self::FullArchiveRequired,
            AppError::HistoricalState => Self::HistoricalState,
            AppError::Locked => Self::StateUnavailable,
            AppError::Storage => Self::Storage,
            AppError::Stale => Self::StaleDecision,
            AppError::Busy => Self::Busy,
            AppError::Git | AppError::Unavailable => Self::EvidenceUnavailable,
            AppError::Uncertain => Self::Uncertain,
            _ => Self::Storage,
        }
    }
}

impl Refusal {
    fn status(self) -> u8 {
        match self {
            Self::Busy | Self::StateUnavailable => 75,
            _ => 2,
        }
    }
}

type Result<T> = std::result::Result<T, Refusal>;

enum Operation {
    Seed,
    Planner(InvoiceCommand),
    Inspect,
    Decision,
    PlanAudit,
    BackupCheck,
    Snapshot,
    Restore(Digest),
}

enum Invocation {
    Help,
    Run {
        root: Option<PathBuf>,
        operation: Operation,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AtlasRun {
    project_id: FixtureProject,
    run_id: String,
    base_sha: forgecrade_application::Sha,
    task: FixtureTask,
    status: FixtureStatus,
    version: u64,
    approval: Option<FixtureApproval>,
}

impl From<FixtureRun> for AtlasRun {
    fn from(run: FixtureRun) -> Self {
        Self {
            project_id: run.project_id,
            run_id: run.run_id,
            base_sha: run.base_sha,
            task: run.task,
            status: run.status,
            version: run.version,
            approval: run.approval,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AtlasReport {
    project_id: FixtureProject,
    runs: Vec<AtlasRun>,
    events: Vec<AuditEvent>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifiedSqlite {
    schema_version: u32,
    projects: usize,
    fixture_runs: u64,
    task_events: usize,
    invoice_events: u64,
    bytes: u64,
    sha256: String,
}

impl From<BackupSummary> for VerifiedSqlite {
    fn from(summary: BackupSummary) -> Self {
        Self {
            schema_version: summary.schema_version,
            projects: summary.projects,
            fixture_runs: summary.fixture_runs,
            task_events: summary.task_events,
            invoice_events: summary.invoice_events,
            bytes: summary.bytes,
            sha256: summary.sha256,
        }
    }
}

#[derive(Serialize)]
struct CaptureSummary {
    version: u8,
    digest: Digest,
    repositories: usize,
}

#[derive(Serialize)]
struct RestoreSummary {
    version: u8,
    digest: Digest,
    projects: usize,
    repositories: usize,
    receipts: usize,
    unresolved: usize,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Report {
    Plan(Box<invoice::Plan>),
    Atlas(AtlasReport),
    Decision(AtlasRun),
    PlanAudit(Vec<forgecrade_application::invoice::AuditEntry>),
    Sqlite(VerifiedSqlite),
    Snapshot(CaptureSummary),
    Restored(RestoreSummary),
}

#[derive(Serialize)]
struct Failure {
    kind: &'static str,
    reason: Refusal,
}

fn parse(args: &[OsString]) -> Result<Invocation> {
    if matches!(args, [item] if item == "--help" || item == "-h") {
        return Ok(Invocation::Help);
    }
    let (root, args) = if let [flag, folder, rest @ ..] = args
        && flag == "--state-dir"
    {
        if folder.is_empty() || folder == "--" {
            return Err(Refusal::InvalidInput);
        }
        (Some(PathBuf::from(folder)), rest)
    } else {
        (None, args)
    };
    let (command, args) = args.split_first().ok_or(Refusal::InvalidInput)?;
    let operation = match (command.to_str(), args) {
        (Some("seed"), []) => Operation::Seed,
        (Some("plan"), []) => Operation::Planner(InvoiceCommand::Run(None)),
        (Some("plan-start"), []) => {
            let limits: invoice::Limits = input_from(io::stdin().lock())?;
            limits.validate().map_err(|_| Refusal::InvalidInput)?;
            Operation::Planner(InvoiceCommand::Run(Some(limits)))
        }
        (Some("plan-control"), []) => {
            Operation::Planner(InvoiceCommand::Control(input_from(io::stdin().lock())?))
        }
        (Some("plan-decision"), []) => {
            Operation::Planner(InvoiceCommand::Decide(input_from(io::stdin().lock())?))
        }
        (Some("inspect"), []) => Operation::Inspect,
        (Some("decision"), []) => Operation::Decision,
        (Some("plan-audit"), []) => Operation::PlanAudit,
        (Some("backup-check"), []) => Operation::BackupCheck,
        (Some("snapshot"), [scope]) if scope == "local" => Operation::Snapshot,
        (Some("restore"), [scope, digest]) if scope == "local" => {
            let digest = digest.to_str().ok_or(Refusal::InvalidInput)?;
            Operation::Restore(digest.parse().map_err(|_| Refusal::InvalidInput)?)
        }
        _ => return Err(Refusal::InvalidInput),
    };
    Ok(Invocation::Run { root, operation })
}

fn input_from<T: serde::de::DeserializeOwned>(input: impl Read) -> Result<T> {
    const LIMIT: usize = 4096;
    let mut buffer = Vec::new();
    input
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut buffer)
        .map_err(|_| Refusal::InvalidInput)?;
    if buffer.len() > LIMIT {
        return Err(Refusal::InvalidInput);
    }
    serde_json::from_slice(&buffer).map_err(|_| Refusal::InvalidInput)
}

fn decision_from(input: impl Read) -> Result<FixtureDecision> {
    let decision: FixtureDecision = input_from(input)?;
    if decision.project_id != FixtureProject::AtlasDemo {
        return Err(Refusal::OutsideFixture);
    }
    Ok(decision)
}

fn run(root: Option<PathBuf>, operation: Operation) -> Result<Report> {
    // Parse the full decision before holding the exclusive desktop state lock.
    let decision = matches!(&operation, Operation::Decision)
        .then(|| decision_from(io::stdin().lock()))
        .transpose()?;
    let root = match root {
        Some(path) => std::path::absolute(path).map_err(|_| Refusal::InvalidInput)?,
        None => forgecrade_platform::data_root().map_err(|_| Refusal::StateUnavailable)?,
    };
    Ok(match operation {
        Operation::Planner(command) => {
            Report::Plan(Box::new(Client::invoice_command_at(&root, command)?))
        }
        Operation::Inspect | Operation::Seed => {
            let state = if matches!(operation, Operation::Seed) {
                Client::atlas_seed_at(&root)?
            } else {
                Client::atlas_inspect_at(&root)?
            };
            Report::Atlas(AtlasReport {
                project_id: state.project_id,
                runs: state.runs.into_iter().map(AtlasRun::from).collect(),
                events: state.events,
            })
        }
        Operation::Decision => Report::Decision(
            Client::atlas_decide_at(&root, decision.ok_or(Refusal::InvalidInput)?)?.into(),
        ),
        Operation::PlanAudit => Report::PlanAudit(Client::invoice_audit_at(&root)?),
        Operation::BackupCheck => Report::Sqlite(Client::backup_check_at(&root)?.into()),
        Operation::Snapshot => {
            let summary = Client::archive_capture_at(&root)?;
            Report::Snapshot(CaptureSummary {
                version: summary.version,
                digest: summary.digest,
                repositories: summary.repositories,
            })
        }
        Operation::Restore(digest) => {
            let report = Client::archive_restore_at(&root, digest)?;
            Report::Restored(RestoreSummary {
                version: report.version,
                digest: report.digest,
                projects: report.projects,
                repositories: report.repositories,
                receipts: report.receipts,
                unresolved: report.unresolved,
            })
        }
    })
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let result = match parse(&args) {
        Ok(Invocation::Help) => {
            return ExitCode::from(u8::from(io::stdout().write_all(USAGE.as_bytes()).is_err()));
        }
        Ok(Invocation::Run { root, operation }) => run(root, operation),
        Err(reason) => Err(reason),
    };
    let (output, status) = match result {
        Ok(report) => (serde_json::to_string(&report), 0),
        Err(reason) => (
            serde_json::to_string(&Failure {
                kind: "refusal",
                reason,
            }),
            reason.status(),
        ),
    };
    match output {
        Ok(output) if writeln!(io::stdout().lock(), "{output}").is_ok() => ExitCode::from(status),
        _ => ExitCode::from(1),
    }
}
