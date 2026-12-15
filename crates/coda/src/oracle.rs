use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

use forgecrade_git::Repository;
use forgecrade_preview::{Check, CheckStatus, Digest, GitSha, PreviewId, Refusal, Version};
use forgecrade_runtime::{CodaError, CodaInvocation, CodaOutput, run_coda_leased};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::ownership;
use crate::profile::{BASE, CodaCase, FILES};

const VECTOR_TIMEOUT: Duration = Duration::from_secs(2);
const SUITE_TIMEOUT: Duration = Duration::from_secs(8);
const LEGACY_VECTORS: &str = include_str!("../assets/legacy.json");
const Q1_VECTORS: &str = include_str!("../assets/q1-sealed.json");
const Q2_VECTORS: &str = include_str!("../assets/q2-sealed.json");
const ORACLE_SOURCE: &str = include_str!("oracle.rs");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CheckId {
    Unit,
    Cli,
    Legacy,
    Sealed,
}

impl CheckId {
    pub(crate) fn parse(value: &str) -> Result<Self, Refusal> {
        match value {
            "unit" => Ok(Self::Unit),
            "cli" => Ok(Self::Cli),
            "legacy" => Ok(Self::Legacy),
            "sealed" => Ok(Self::Sealed),
            _ => Err(Refusal::CheckScope),
        }
    }

    pub(crate) fn id(self) -> Result<PreviewId, Refusal> {
        PreviewId::try_from(match self {
            Self::Unit => "unit",
            Self::Cli => "cli",
            Self::Legacy => "legacy",
            Self::Sealed => "sealed",
        })
    }

    fn visible_files(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Unit => Some(&["test/select.test.mjs", "test/summary.test.mjs"]),
            Self::Cli => Some(&["test/cli.test.mjs"]),
            Self::Legacy | Self::Sealed => None,
        }
    }

    fn vectors(self, case: CodaCase) -> Result<&'static str, Refusal> {
        match (self, case) {
            (Self::Legacy, _) => Ok(LEGACY_VECTORS),
            (Self::Sealed, CodaCase::Q1) => Ok(Q1_VECTORS),
            (Self::Sealed, CodaCase::Q2) => Ok(Q2_VECTORS),
            _ => Err(Refusal::CheckScope),
        }
    }
}

pub(crate) fn suite_digest(
    case: CodaCase,
    id: CheckId,
    snapshot: &[(&str, &[u8])],
) -> Result<Digest, Refusal> {
    let oracle = Digest::from_bytes(ORACLE_SOURCE);
    if let Some(paths) = id.visible_files() {
        let hashes: Vec<_> = paths
            .iter()
            .map(|&name| {
                snapshot
                    .iter()
                    .find(|(path, _)| *path == name)
                    .map(|(_, bytes)| Digest::from_bytes(bytes))
                    .ok_or(Refusal::FileScope)
            })
            .collect::<Result<_, _>>()?;
        let command = ["--test"]
            .into_iter()
            .chain(paths.iter().copied())
            .collect::<Vec<_>>();
        forgecrade_preview::canonical_digest(&json!({
            "files": hashes,
            "command": command,
            "oracle": oracle,
        }))
    } else {
        let vectors: Value =
            serde_json::from_str(id.vectors(case)?).map_err(|_| Refusal::PlanBinding)?;
        forgecrade_preview::canonical_digest(&json!({ "vectors": vectors, "oracle": oracle }))
    }
}

pub(crate) struct Snapshot(Vec<Vec<u8>>);

impl Snapshot {
    pub(crate) async fn read(repo: &Repository, sha: &GitSha) -> Result<Self, Refusal> {
        let repo = repo.clone();
        let sha = sha.clone();
        let bytes = tokio::task::spawn_blocking(move || {
            let paths = FILES.map(|(path, _)| path);
            repo.read_exact_snapshot(sha.as_str(), &paths)
        })
        .await
        .map_err(|_| Refusal::RepositoryUnavailable)?
        .map_err(|_| Refusal::RepositoryUnavailable)?;
        Ok(Self(bytes))
    }

    pub(crate) fn bindings(&self) -> Vec<(&'static str, &[u8])> {
        FILES
            .iter()
            .zip(&self.0)
            .map(|((name, _), bytes)| (*name, bytes.as_slice()))
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vector {
    criterion: PreviewId,
    args: Vec<String>,
    input: Value,
    expected: Expected,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Expected {
    exit_code: u8,
    stdout: Value,
}

struct Score {
    status: CheckStatus,
    exit: Option<i64>,
    passed: Option<u64>,
    total: Option<u64>,
    reason: Option<&'static str>,
}

impl Score {
    fn counted(passed: u64, total: u64) -> Self {
        let success = passed == total;
        Self {
            status: if success {
                CheckStatus::Pass
            } else {
                CheckStatus::Fail
            },
            exit: Some(i64::from(!success)),
            passed: Some(passed),
            total: Some(total),
            reason: (!success).then_some("assertions_failed"),
        }
    }

    fn runner(error: CodaError, token: &CancellationToken) -> Self {
        let interrupted = error == CodaError::Interrupted;
        let aborted = token.is_cancelled();
        Self {
            status: if interrupted && !aborted {
                CheckStatus::Timeout
            } else {
                CheckStatus::Error
            },
            exit: None,
            passed: None,
            total: None,
            reason: Some(match error {
                CodaError::Unavailable => "sandbox_unavailable",
                CodaError::InvalidInput => "staging_io",
                CodaError::Interrupted if aborted => "aborted",
                CodaError::Interrupted => "runner_interrupted",
            }),
        }
    }
}

/// Independently evaluate the sealed portion on a committed synthetic candidate.
pub async fn sealed_check(
    case: CodaCase,
    path: &Path,
    sha: &GitSha,
    cancel: CancellationToken,
) -> Result<Check, Refusal> {
    let lease = ownership::host_qa(&cancel).await?;
    let path = path.to_owned();
    let candidate = sha.clone();
    let repo = tokio::task::spawn_blocking(move || {
        let repo = Repository::inspect(&path).map_err(|_| Refusal::RepositoryUnavailable)?;
        repo.require_local()
            .map_err(|_| Refusal::RepositoryUnavailable)?;
        verify_fixture_ancestry(&repo, candidate)?;
        Ok::<_, Refusal>(repo)
    })
    .await
    .map_err(|_| Refusal::RepositoryUnavailable)??;
    let snapshot = Snapshot::read(&repo, sha).await?;
    check(
        case,
        sha,
        CheckId::Sealed,
        &snapshot,
        QaRun {
            budget: SUITE_TIMEOUT,
            cancel,
            lease: &lease,
        },
        || async { Ok(()) },
    )
    .await
}

fn verify_fixture_ancestry(repo: &Repository, candidate: GitSha) -> Result<(), Refusal> {
    let mut pending = VecDeque::from([candidate.to_string()]);
    let mut seen = BTreeSet::new();
    let mut reached_root = false;
    while let Some(sha) = pending.pop_front() {
        if !seen.insert(sha.clone()) {
            continue;
        }
        if seen.len() > 32 {
            return Err(Refusal::OutsideScope);
        }
        let parents = repo
            .parents(&sha)
            .map_err(|_| Refusal::RepositoryUnavailable)?;
        if parents.is_empty() {
            if sha != BASE {
                return Err(Refusal::OutsideScope);
            }
            reached_root = true;
        }
        pending.extend(parents);
    }
    if reached_root {
        Ok(())
    } else {
        Err(Refusal::OutsideScope)
    }
}

pub(crate) struct QaRun<'a> {
    pub(crate) budget: Duration,
    pub(crate) cancel: CancellationToken,
    pub(crate) lease: &'a File,
}

pub(crate) async fn check<E, G, F>(
    case: CodaCase,
    sha: &GitSha,
    id: CheckId,
    snapshot: &Snapshot,
    qa: QaRun<'_>,
    mut guard: G,
) -> Result<Check, E>
where
    E: From<Refusal>,
    G: FnMut() -> F,
    F: Future<Output = Result<(), E>> + Send,
{
    let start = Instant::now();
    let files = snapshot.bindings();
    let digest = suite_digest(case, id, &files)?;
    let mut scoped = files;
    scoped.retain(|(path, _)| {
        !path.starts_with("test/") || id.visible_files().is_some_and(|paths| paths.contains(path))
    });
    let score = if id.visible_files().is_some() {
        guard().await?;
        let command = if id == CheckId::Unit {
            CodaInvocation::Unit
        } else {
            CodaInvocation::CliTests
        };
        match run_coda_leased(
            &scoped,
            command,
            qa.budget.min(VECTOR_TIMEOUT),
            qa.cancel.clone(),
            qa.lease,
        )
        .await
        {
            Ok(output) => visible(&output),
            Err(error) => Score::runner(error, &qa.cancel),
        }
    } else {
        vectors(case, id, &scoped, &qa, &mut guard).await?
    };
    Ok(Check {
        version: Version,
        case_id: case.id()?,
        candidate_sha: sha.clone(),
        suite_digest: digest,
        check_id: id.id()?,
        exit_code: score.exit,
        passed: score.passed,
        total: score.total,
        duration_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or_default()),
        reason: score.reason.map(PreviewId::try_from).transpose()?,
        status: score.status,
    })
}

async fn vectors<E, G, F>(
    case: CodaCase,
    id: CheckId,
    files: &[(&str, &[u8])],
    qa: &QaRun<'_>,
    guard: &mut G,
) -> Result<Score, E>
where
    E: From<Refusal>,
    G: FnMut() -> F,
    F: Future<Output = Result<(), E>> + Send,
{
    let vectors: Vec<Vector> =
        serde_json::from_str(id.vectors(case)?).map_err(|_| Refusal::PlanBinding)?;
    let total = u64::try_from(vectors.len()).map_err(|_| Refusal::Budget)?;
    let mut passed = 0;
    let start = Instant::now();
    for (index, vector) in vectors.into_iter().enumerate() {
        guard().await?;
        let argv = vector.args.iter().map(String::as_str).collect::<Vec<_>>();
        let stdin = serde_json::to_vec(&vector.input).map_err(|_| Refusal::PlanBinding)?;
        let remaining = qa
            .budget
            .min(SUITE_TIMEOUT)
            .saturating_sub(start.elapsed())
            .min(VECTOR_TIMEOUT);
        let result = run_coda_leased(
            files,
            CodaInvocation::Cli {
                args: &argv,
                stdin: &stdin,
            },
            remaining,
            qa.cancel.clone(),
            qa.lease,
        )
        .await;
        match result {
            Ok(output) => passed += u64::from(vector_matches(&output, &vector)),
            Err(error) => {
                let mut score = Score::runner(error, &qa.cancel);
                score.passed = (index > 0).then_some(passed);
                score.total = Some(total);
                return Ok(score);
            }
        }
    }
    Ok(Score::counted(passed, total))
}

fn vector_matches(output: &CodaOutput, vector: &Vector) -> bool {
    if !matches!(
        vector.criterion.as_str(),
        "legacy" | "usage" | "status" | "owner" | "empty"
    ) || output.exit != vector.expected.exit_code
        || output.stderr
            != if output.exit == 2 {
                b"usage\n".as_slice()
            } else {
                b""
            }
    {
        return false;
    }
    match &vector.expected.stdout {
        Value::String(expected) => output.stdout == expected.as_bytes(),
        expected => {
            serde_json::from_slice::<Value>(&output.stdout).is_ok_and(|actual| actual == *expected)
        }
    }
}

fn visible(output: &CodaOutput) -> Score {
    let counts = std::str::from_utf8(&output.stdout).ok().and_then(tap);
    match counts {
        Some((passed, total)) if output.exit == u8::from(passed != total) => {
            Score::counted(passed, total)
        }
        _ => Score {
            status: CheckStatus::Error,
            exit: Some(i64::from(output.exit)),
            passed: None,
            total: None,
            reason: Some("unverified_tap"),
        },
    }
}

fn tap(stdout: &str) -> Option<(u64, u64)> {
    if !stdout.starts_with("TAP version 13\n") || !stdout.ends_with('\n') {
        return None;
    }
    let footer = stdout.lines().rev().take(9).collect::<Vec<_>>();
    let [
        duration,
        todo,
        skipped,
        cancelled,
        failed,
        passed,
        suites,
        total,
        plan,
    ] = footer.as_slice()
    else {
        return None;
    };
    let duration = duration.strip_prefix("# duration_ms ")?;
    if !duration
        .split('.')
        .all(|digits| !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit()))
        || duration.matches('.').count() > 1
        || [*todo, *skipped, *cancelled] != ["# todo 0", "# skipped 0", "# cancelled 0"]
    {
        return None;
    }
    let count = |line: &str, prefix: &str| {
        let digits = line.strip_prefix(prefix)?;
        (!digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit()))
            .then(|| digits.parse::<u64>().ok())
            .flatten()
    };
    let plan = count(plan, "1..")?;
    let total = count(total, "# tests ")?;
    let suites = count(suites, "# suites ")?;
    let passed = count(passed, "# pass ")?;
    let failed = count(failed, "# fail ")?;
    (plan > 0
        && plan <= total.checked_add(suites)?
        && total >= 2
        && passed.checked_add(failed)? == total)
        .then_some((passed, total))
}

#[cfg(test)]
mod tests {
    use super::tap;

    const PASS: &str = "TAP version 13\nok 1\nok 2\n1..2\n# tests 2\n# suites 0\n# pass 2\n# fail 0\n# cancelled 0\n# skipped 0\n# todo 0\n# duration_ms 1.12\n";

    #[test]
    fn tap_requires_complete_consistent_footer_at_end() {
        assert_eq!(tap(PASS), Some((2, 2)));
        for invalid in [
            PASS.replace("# skipped 0", "# skipped 1"),
            PASS.replace("# fail 0", "# fail 1"),
            PASS.replace("1.12", "1.1.2"),
            format!("{PASS}trailing diagnostic\n"),
            PASS.replace("1..2", "1..+2"),
            PASS.replace("1..2", "1..0"),
            PASS.replace("# suites 0", ""),
        ] {
            assert_eq!(tap(&invalid), None);
        }
    }
}
