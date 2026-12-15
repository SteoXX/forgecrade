use std::path::Path;
use std::time::Duration;

use forgecrade_git::IsolatedRepository;
use forgecrade_preview::{Brief, Digest, GitSha, Intent, Manifest, PreviewId, PreviewKey, Refusal};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::oracle::{CheckId, suite_digest};

pub(crate) const BASE: &str = "4cdd925db90822d92c7e1d12800a21e671c6b4d6";
pub(crate) const FILES: [(&str, &[u8]); 6] = [
    ("cli.mjs", include_bytes!("../assets/base/cli.mjs.txt")),
    (
        "src/select.mjs",
        include_bytes!("../assets/base/select.mjs.txt"),
    ),
    (
        "src/summary.mjs",
        include_bytes!("../assets/base/summary.mjs.txt"),
    ),
    (
        "test/cli.test.mjs",
        include_bytes!("../assets/base/cli.test.mjs.txt"),
    ),
    (
        "test/select.test.mjs",
        include_bytes!("../assets/base/select.test.mjs.txt"),
    ),
    (
        "test/summary.test.mjs",
        include_bytes!("../assets/base/summary.test.mjs.txt"),
    ),
];

pub(crate) const CHECK_LIMIT_MS: u64 = 15_000;
pub(crate) const MAX_AGE_MS: u64 = 900_000;
pub(crate) const AGGREGATE: [CheckId; 3] = [CheckId::Unit, CheckId::Cli, CheckId::Legacy];

/// The two independently evaluated Coda requirements.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CodaCase {
    /// Add a case-sensitive filter for job status.
    Q1,
    /// Add a case-sensitive filter for job owner.
    Q2,
}

impl TryFrom<&str> for CodaCase {
    type Error = Refusal;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "q1" => Ok(Self::Q1),
            "q2" => Ok(Self::Q2),
            _ => Err(Refusal::OutsideScope),
        }
    }
}

impl CodaCase {
    pub(crate) fn id(self) -> Result<PreviewId, Refusal> {
        PreviewId::try_from(match self {
            Self::Q1 => "q1",
            Self::Q2 => "q2",
        })
    }

    fn prototype(self) -> &'static str {
        match self {
            Self::Q1 => include_str!("../assets/q1.json"),
            Self::Q2 => include_str!("../assets/q2.json"),
        }
    }
}

/// Frozen Coda brief and manifest for a single preview revision.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodaInputs {
    /// Operator request in the v1 preview contract.
    pub brief: Brief,
    /// Trusted fixed-command manifest.
    pub manifest: Manifest,
}

/// Seed a new synthetic checkout, preserving the legacy base SHA.
pub fn seed_coda(destination: &Path) -> Result<GitSha, Refusal> {
    let (_, sha) = seed_isolated(destination)?;
    Ok(sha)
}

pub(crate) fn seed_isolated(destination: &Path) -> Result<(IsolatedRepository, GitSha), Refusal> {
    let repo =
        IsolatedRepository::create(destination).map_err(|_| Refusal::RepositoryUnavailable)?;
    let sha = repo
        .seed_as(&FILES, "Coda fixture base", "Coda", "coda@example.invalid")
        .map_err(|_| Refusal::RepositoryUnavailable)?;
    if sha != BASE {
        return Err(Refusal::PlanBinding);
    }
    Ok((repo, GitSha::try_from(sha)?))
}

/// Build the trusted input files for the exact local fixture environment.
pub async fn coda_inputs(
    case: CodaCase,
    key: &PreviewKey,
    project: &PreviewId,
) -> Result<CodaInputs, Refusal> {
    let mut inputs: CodaInputs =
        serde_json::from_str(case.prototype()).map_err(|_| Refusal::PlanBinding)?;
    inputs.brief.run_id = key.run_id.clone();
    inputs.brief.revision = key.revision;
    inputs.brief.project = project.clone();
    inputs.manifest.environment_digest = environment_digest().await?;
    inputs.manifest.suites.visible_digest = forgecrade_preview::canonical_digest(&json!({
        "unit": suite_digest(case, CheckId::Unit, &FILES)?,
        "cli": suite_digest(case, CheckId::Cli, &FILES)?,
    }))?;
    inputs.manifest.suites.sealed_digest = suite_digest(case, CheckId::Sealed, &FILES)?;
    Ok(inputs)
}

pub(crate) async fn validate(intent: &Intent) -> Result<CodaCase, Refusal> {
    let context = intent.context();
    let case = CodaCase::try_from(context.case.case_id.as_str())?;
    let inputs = coda_inputs(case, &context.key(), intent.project()).await?;
    let brief = forgecrade_preview::canonical_digest(&inputs.brief)?;
    let manifest = forgecrade_preview::canonical_digest(&inputs.manifest)?;
    if context.case.base_sha.as_str() != BASE
        || intent.branch() != &inputs.brief.branch
        || &inputs.manifest != intent.manifest()
        || context.case.brief_digest != brief
        || context.case.suite_digest != manifest
        || context.objective != inputs.brief.objective
        || context.constraints != inputs.brief.constraints
        || context.criteria != inputs.brief.criteria
        || context.files.len() != FILES.len()
        || context.files.iter().any(|file| {
            !file.writable
                || !FILES.iter().any(|(name, bytes)| {
                    *name == file.path.as_str() && Digest::from_bytes(bytes) == file.digest
                })
        })
    {
        return Err(Refusal::PlanBinding);
    }
    Ok(case)
}

pub(crate) async fn executable() -> Result<(), Refusal> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64"))
        || !tokio::task::spawn_blocking(crate::worker::available)
            .await
            .unwrap_or(false)
        || forgecrade_runtime::coda_node_identity().await.is_none()
    {
        return Err(Refusal::ExecutionUnavailable);
    }
    Ok(())
}

async fn environment_digest() -> Result<Digest, Refusal> {
    let node = forgecrade_runtime::coda_node_identity().await;
    let git = program_version("/usr/bin/git").await;
    let bwrap = program_version("/usr/bin/bwrap").await;
    let prlimit = program_version("/usr/bin/prlimit").await;
    forgecrade_preview::canonical_digest(&json!({
        "os": std::env::consts::OS,
        "architecture": std::env::consts::ARCH,
        "node": node,
        "git": git,
        "bubblewrap": bwrap,
        "prlimit": prlimit,
        "runner": "forgecrade-coda-rust-v2",
        "sandbox": "private namespaces; read-only /usr and /check; no host environment",
    }))
}

async fn program_version(path: &str) -> Option<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::process::Command::new(path)
            .arg("--version")
            .env_clear()
            .env("LC_ALL", "C")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() || output.stdout.len() > 4096 {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim().to_owned())
}
