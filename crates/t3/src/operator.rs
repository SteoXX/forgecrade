//! Offline verification shared by the desktop and the operator command.

use std::path::PathBuf;

use serde::Serialize;
use tokio_util::sync::CancellationToken;

/// Counts from both verified synthetic profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfflineSummary {
    /// Confirmed M2 turns after restart.
    pub m2_turns: usize,
    /// Confirmed Invoice turns including review and recovery.
    pub invoice_turns: usize,
}

/// The independent synthetic profiles provided by the packed sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OfflineProfile {
    /// The fixed synthetic evidence task.
    M2,
    /// The synthetic invoice with scoped calculation and review turns.
    Invoice,
}

/// Phase of an offline check, independent of user input and provider output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OfflineStage {
    /// Operator arguments.
    Arguments,
    /// Supported build target.
    Platform,
    /// Pinned external bundle verification.
    Bundle,
    /// Detection of the installed sibling helper.
    Sidecar,
    /// Creation of the disposable repository.
    Fixture,
    /// Startup of the scoped runtime.
    Launch,
    /// Scoped turn dispatch and observation.
    Dispatch,
    /// Exact fixture evidence checks.
    Evidence,
    /// Reopening the scoped runtime.
    Restart,
    /// Reconciliation after restart.
    Recovery,
    /// Confirmed process teardown.
    Shutdown,
}

/// Safe-to-display failure. It contains no local path, run ID or provider output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{code}")]
pub struct OfflineFailure {
    /// The phase in which the operation stopped.
    pub stage: OfflineStage,
    /// Stable, short failure code.
    #[serde(rename = "reason")]
    pub code: &'static str,
}

impl OfflineFailure {
    const fn new(stage: OfflineStage, code: &'static str) -> Self {
        Self { stage, code }
    }
}

/// Validated inputs to a packaged offline T3 smoke check.
pub struct OfflineCheck {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    bundle: PathBuf,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    sidecar: PathBuf,
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    _unsupported: (),
}

impl OfflineCheck {
    /// Checks the pinned external bundle and locates the sibling Rust sidecar.
    /// No provider is started during this operation.
    ///
    /// # Errors
    ///
    /// Returns a sanitized failure for a missing tool, a nonmatching bundle,
    /// cancellation or an unsupported operating system or architecture.
    pub async fn prepare(
        bundle: PathBuf,
        cancellation: &CancellationToken,
    ) -> Result<Self, OfflineFailure> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            let cancellation = cancellation.clone();
            tokio::task::spawn_blocking(move || {
                let bundle = linux::verified_bundle(&bundle, &cancellation)?;
                let sidecar = linux::sibling_sidecar()?;
                Ok(Self { bundle, sidecar })
            })
            .await
            .map_err(|_| OfflineFailure::new(OfflineStage::Bundle, "runtime-unavailable"))?
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let _ = (bundle, cancellation);
            Err(OfflineFailure::new(
                OfflineStage::Platform,
                "unsupported-platform",
            ))
        }
    }

    /// Runs one fixture and returns its verified turn count. State and Git
    /// activity are confined to newly created temporary directories.
    ///
    /// # Errors
    ///
    /// Returns a sanitized failure for cancellation or an unverified outcome.
    /// Runtime and provider processes are stopped before reporting the result.
    pub async fn run(
        &self,
        profile: OfflineProfile,
        cancellation: &CancellationToken,
    ) -> Result<usize, OfflineFailure> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            if cancellation.is_cancelled() {
                return Err(OfflineFailure::new(OfflineStage::Launch, "cancelled"));
            }
            match profile {
                OfflineProfile::M2 => linux::m2(&self.bundle, &self.sidecar, cancellation).await,
                OfflineProfile::Invoice => {
                    linux::invoice(&self.bundle, &self.sidecar, cancellation).await
                }
            }
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let _ = (self, profile, cancellation);
            Err(OfflineFailure::new(
                OfflineStage::Platform,
                "unsupported-platform",
            ))
        }
    }
}

/// Verifies both synthetic T3 profiles on Linux x86-64 using the explicit
/// pinned bundle and the Rust sidecar beside the current executable.
///
/// # Errors
///
/// Returns a sanitized failure if a prerequisite is missing, a profile cannot
/// be confirmed, the platform is unsupported or the caller cancels the check.
pub async fn check_offline(
    bundle: PathBuf,
    cancellation: CancellationToken,
) -> Result<OfflineSummary, OfflineFailure> {
    let check = OfflineCheck::prepare(bundle, &cancellation).await?;
    let m2_turns = check.run(OfflineProfile::M2, &cancellation).await?;
    let invoice_turns = check.run(OfflineProfile::Invoice, &cancellation).await?;
    Ok(OfflineSummary {
        m2_turns,
        invoice_turns,
    })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux {
    use std::{
        collections::HashSet,
        fs::{self, File, OpenOptions},
        io::{Read, Write},
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use crate::{
        DispatchLease, DispatchVersion, M2Adapter, M2Input, M2Snapshot, Observation,
        OfflineT3Session, ProviderAdapter, ProviderError, T3Adapter, TurnIntent, TurnReceipt,
        WorktreeProof,
    };
    use sha2::{Digest, Sha256};
    use tokio_util::sync::CancellationToken;

    use super::{OfflineFailure as Failure, OfflineStage as Stage};

    // SHA-256 of the Linux x64 executable extracted from the qualified archive.
    const T3_SHA256: &str = "2b1bf68473172390ea36885fb73cb5ef1c93e1d5f8d6afcfc380ae607a1f3957";
    const OBSERVATION_BUDGET: Duration = Duration::from_secs(30);

    pub(super) fn verified_bundle(
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<PathBuf, Failure> {
        let wrong = || Failure::new(Stage::Bundle, "bundle-unavailable");
        if cancel.is_cancelled() {
            return Err(Failure::new(Stage::Bundle, "cancelled"));
        }
        let bundle = path.canonicalize().map_err(|_| wrong())?;
        let binary = bundle.join("t3");
        let metadata = fs::symlink_metadata(&binary).map_err(|_| wrong())?;
        if !metadata.is_file() || metadata.len() > 200 * 1024 * 1024 {
            return Err(wrong());
        }
        let mut file = File::open(binary)
            .map_err(|_| wrong())?
            .take(200 * 1024 * 1024 + 1);
        let mut digest = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            if cancel.is_cancelled() {
                return Err(Failure::new(Stage::Bundle, "cancelled"));
            }
            let read = file.read(&mut buffer).map_err(|_| wrong())?;
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
        }
        let actual: String = digest
            .finalize()
            .into_iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if actual != T3_SHA256 {
            return Err(Failure::new(Stage::Bundle, "unexpected-runtime-digest"));
        }
        Ok(bundle)
    }

    pub(super) fn sibling_sidecar() -> Result<PathBuf, Failure> {
        let absent = || Failure::new(Stage::Sidecar, "sibling-sidecar-unavailable");
        let current = std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .map_err(|_| absent())?;
        let sidecar = current
            .parent()
            .ok_or_else(absent)?
            .join("forgecrade-t3-sidecar");
        if !fs::symlink_metadata(&sidecar).is_ok_and(|metadata| metadata.is_file()) {
            return Err(absent());
        }
        Ok(sidecar)
    }

    struct Fixture {
        state: tempfile::TempDir,
        repo: PathBuf,
        seed: String,
    }

    impl Fixture {
        fn create() -> Result<Self, Failure> {
            let failure = || Failure::new(Stage::Fixture, "fixture-unavailable");
            let state = tempfile::Builder::new()
                .prefix("forgecrade-smoke-")
                .tempdir_in("/tmp")
                .map_err(|_| failure())?;
            let repo = state.path().join("repo");
            fs::create_dir(&repo).map_err(|_| failure())?;
            git(&repo, &["init", "--template=", "-q", "-b", "main"]).map_err(|_| failure())?;
            commit(&repo, "Synthetic seed", &[]).map_err(|_| failure())?;
            let seed = git(&repo, &["rev-parse", "--verify", "HEAD"]).map_err(|_| failure())?;
            Ok(Self { state, repo, seed })
        }

        fn verify_source(&self) -> Result<(), Failure> {
            let evidence = || Failure::new(Stage::Evidence, "source-changed");
            if git(&self.repo, &["rev-parse", "--verify", "HEAD"]).map_err(|_| evidence())?
                != self.seed
                || git(&self.repo, &["symbolic-ref", "--short", "HEAD"]).map_err(|_| evidence())?
                    != "main"
                || !git(&self.repo, &["status", "--porcelain"])
                    .map_err(|_| evidence())?
                    .is_empty()
                || !git(&self.repo, &["remote"])
                    .map_err(|_| evidence())?
                    .is_empty()
            {
                return Err(evidence());
            }
            Ok(())
        }

        fn verify(
            &self,
        ) -> impl Fn(&WorktreeProof<'_>) -> Result<(), ProviderError> + Send + Sync + 'static
        {
            let repo = self.repo.clone();
            move |proof| {
                let common_dir = git(
                    proof.path,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )?;
                if Path::new(&common_dir) != repo.join(".git")
                    || git(proof.path, &["rev-parse", "--verify", "HEAD"])? != proof.sha
                    || git(proof.path, &["symbolic-ref", "--short", "HEAD"])? != proof.branch
                {
                    return Err(ProviderError::Scope);
                }
                Ok(())
            }
        }
    }

    fn git(path: &Path, args: &[&str]) -> Result<String, ProviderError> {
        let child = Command::new("/usr/bin/git")
            .env_clear()
            .env("HOME", path)
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .arg("-C")
            .arg(path)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "user.name=ForgeCrade Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .map_err(|_| ProviderError::Transport)?;
        if !child.status.success() || child.stdout.len() > 64 * 1024 {
            return Err(ProviderError::Transport);
        }
        Ok(String::from_utf8(child.stdout)
            .map_err(|_| ProviderError::Protocol)?
            .trim()
            .to_owned())
    }

    fn commit(path: &Path, message: &str, files: &[&str]) -> Result<String, ProviderError> {
        if !files.is_empty() {
            let mut args = vec!["add", "--"];
            args.extend_from_slice(files);
            git(path, &args)?;
        }
        git(path, &["commit", "-q", "--allow-empty", "-m", message])?;
        git(path, &["rev-parse", "--verify", "HEAD"])
    }

    fn rejected(stage: Stage, reason: &'static str) -> Failure {
        Failure::new(stage, reason)
    }

    fn adapter_failure(stage: Stage) -> impl FnOnce(ProviderError) -> Failure {
        move |error| {
            rejected(
                stage,
                match error {
                    ProviderError::Scope => "scope-refused",
                    ProviderError::Unavailable => "runtime-unavailable",
                    ProviderError::Protocol => "protocol-incompatible",
                    ProviderError::Transport => "transport-failed",
                    ProviderError::Cancelled => "cancelled",
                    ProviderError::Expired => "deadline-exceeded",
                    ProviderError::Conflict => "conflicting-evidence",
                    ProviderError::Storage => "journal-unavailable",
                    ProviderError::Stopped(_) => "provider-stopped",
                },
            )
        }
    }

    fn lease() -> Result<DispatchLease, ProviderError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ProviderError::Expired)?;
        let expires_at = u64::try_from(now.as_millis())
            .map_err(|_| ProviderError::Expired)?
            .checked_add(120_000)
            .ok_or(ProviderError::Expired)?;
        DispatchLease::new(1, expires_at)
    }

    pub(super) async fn m2(
        bundle: &Path,
        sidecar: &Path,
        cancel: &CancellationToken,
    ) -> Result<usize, Failure> {
        let fixture = tokio::task::spawn_blocking(Fixture::create)
            .await
            .map_err(|_| Failure::new(Stage::Fixture, "fixture-unavailable"))??;
        let input = M2Input::new(&fixture.seed).map_err(adapter_failure(Stage::Fixture))?;
        let fixture_ref = &fixture;
        let open = |stage| async move {
            let session =
                OfflineT3Session::launch_m2(fixture_ref.state.path(), bundle, sidecar, cancel)
                    .await
                    .map_err(adapter_failure(stage))?;
            let worktrees = session.worktrees().to_owned();
            M2Adapter::new(
                session,
                fixture_ref.state.path(),
                worktrees,
                fixture_ref.verify(),
            )
            .map_err(adapter_failure(stage))
        };
        let first = open(Stage::Launch).await?;
        let observed = async {
            let mut status = first.submit(&input, &mut lease, cancel).await?;
            loop {
                match status {
                    M2Snapshot::Completed(binding) => return Ok(binding),
                    M2Snapshot::Failed => return Err(ProviderError::Conflict),
                    M2Snapshot::Unknown => tokio::time::sleep(Duration::from_millis(100)).await,
                }
                status = first.inspect(&input, cancel).await?;
            }
        };
        let result = tokio::time::timeout(OBSERVATION_BUDGET, observed).await;
        let shutdown = first.into_transport().shutdown().await;
        let binding = result
            .map_err(|_| rejected(Stage::Dispatch, "deadline-exceeded"))?
            .map_err(adapter_failure(Stage::Dispatch))?;
        shutdown.map_err(adapter_failure(Stage::Shutdown))?;
        fixture.verify_source()?;

        let reopened = open(Stage::Restart).await?;
        let deny_send = &mut || Err(ProviderError::Conflict);
        let recovered = reopened.submit(&input, deny_send, cancel).await;
        let shutdown = reopened.into_transport().shutdown().await;
        if recovered.map_err(adapter_failure(Stage::Recovery))? != M2Snapshot::Completed(binding) {
            return Err(rejected(Stage::Recovery, "snapshot-changed"));
        }
        shutdown.map_err(adapter_failure(Stage::Shutdown))?;
        fixture.verify_source()?;
        Ok(1)
    }

    pub(super) async fn invoice(
        bundle: &Path,
        sidecar: &Path,
        cancel: &CancellationToken,
    ) -> Result<usize, Failure> {
        let fixture = tokio::task::spawn_blocking(Fixture::create)
            .await
            .map_err(|_| Failure::new(Stage::Fixture, "fixture-unavailable"))??;
        let staging = fixture.state.path().join("candidate");
        let candidate_path = staging
            .to_str()
            .ok_or_else(|| rejected(Stage::Fixture, "fixture-unavailable"))?;
        git(
            &fixture.repo,
            &[
                "worktree",
                "add",
                "-qb",
                "smoke/candidate",
                candidate_path,
                &fixture.seed,
            ],
        )
        .map_err(adapter_failure(Stage::Fixture))?;
        let fixture_ref = &fixture;
        let open = |stage| async move {
            let session =
                OfflineT3Session::launch(fixture_ref.state.path(), bundle, sidecar, cancel)
                    .await
                    .map_err(adapter_failure(stage))?;
            let worktrees = session.worktrees().to_owned();
            T3Adapter::new(
                session,
                fixture_ref.state.path(),
                worktrees,
                fixture_ref.verify(),
            )
            .map_err(adapter_failure(stage))
        };
        let adapter = open(Stage::Launch).await?;
        let produced = invoice_turns(&adapter, &fixture.seed, &staging, cancel).await;
        let shutdown = adapter.into_transport().shutdown().await;
        let produced = produced?;
        shutdown.map_err(adapter_failure(Stage::Shutdown))?;
        fixture.verify_source()?;

        // Remove one app-side receipt to prove that recovery uses the original
        // persisted runtime state, rather than only testing the receipt cache.
        let (review, before) = produced
            .last()
            .ok_or_else(|| rejected(Stage::Evidence, "missing-evidence"))?;
        fs::remove_file(
            fixture
                .state
                .path()
                .join("t3-receipts")
                .join(format!("{}.receipt", review.key())),
        )
        .map_err(|_| rejected(Stage::Recovery, "receipt-unavailable"))?;
        let reopened = open(Stage::Restart).await?;
        let recovered = reopened.observe(review, cancel).await;
        let shutdown = reopened.into_transport().shutdown().await;
        if recovered.map_err(adapter_failure(Stage::Recovery))?
            != Observation::Completed(before.clone())
        {
            return Err(rejected(Stage::Recovery, "snapshot-changed"));
        }
        shutdown.map_err(adapter_failure(Stage::Shutdown))?;
        fixture.verify_source()?;
        Ok(produced.len())
    }

    async fn invoice_turns(
        adapter: &T3Adapter<OfflineT3Session>,
        seed: &str,
        staging: &Path,
        cancel: &CancellationToken,
    ) -> Result<Vec<(TurnIntent, TurnReceipt)>, Failure> {
        let run = uuid::Uuid::new_v4();
        let mut produced = Vec::new();
        let mut source = seed.to_owned();
        let mut turns = HashSet::new();
        let mut trees = HashSet::new();
        for (role, expected, artifact) in [
            ("net-1", "100", Some("net.txt")),
            ("tax-1", "22", Some("tax.txt")),
            ("total-1", "122", Some("total.txt")),
            ("review", "APPROVE", None),
        ] {
            let revision = if matches!(role, "net-1" | "tax-1") {
                seed
            } else {
                &source
            };
            let intent =
                TurnIntent::new(&format!("{run}-{role}"), revision, DispatchVersion::Scoped)
                    .map_err(adapter_failure(Stage::Dispatch))?;
            let receipt = invoice_turn(adapter, &intent, cancel).await?;
            let expected = if artifact.is_some() {
                expected.to_owned()
            } else {
                format!("{expected} {source}")
            };
            if receipt.output() != expected
                || !turns.insert(receipt.turn().thread_id().to_owned())
                || !trees.insert(receipt.turn().worktree().to_owned())
            {
                return Err(rejected(Stage::Evidence, "unexpected-fixture-evidence"));
            }
            if let Some(name) = artifact {
                let mut file = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(staging.join(name))
                    .map_err(|_| rejected(Stage::Evidence, "fixture-artifact-unavailable"))?;
                writeln!(file, "{}", receipt.output())
                    .and_then(|()| file.sync_all())
                    .map_err(|_| rejected(Stage::Evidence, "fixture-artifact-unavailable"))?;
            }
            let changed: &[&str] = match role {
                "tax-1" => &["net.txt", "tax.txt"],
                "total-1" => &["total.txt"],
                _ => &[],
            };
            if !changed.is_empty() {
                source = commit(staging, "Synthetic result", changed)
                    .map_err(adapter_failure(Stage::Evidence))?;
            }
            produced.push((intent, receipt));
        }
        Ok(produced)
    }

    async fn invoice_turn(
        adapter: &T3Adapter<OfflineT3Session>,
        intent: &TurnIntent,
        cancel: &CancellationToken,
    ) -> Result<TurnReceipt, Failure> {
        tokio::time::timeout(OBSERVATION_BUDGET, async {
            let mut status = adapter
                .start(
                    intent,
                    "Run the scoped synthetic invoice step.",
                    &mut lease,
                    cancel,
                )
                .await?;
            loop {
                match status {
                    Observation::Completed(receipt) => return Ok(receipt),
                    Observation::Stopped => return Err(ProviderError::Conflict),
                    Observation::Pending | Observation::Uncertain => {
                        tokio::time::sleep(Duration::from_millis(100)).await
                    }
                }
                status = adapter.observe(intent, cancel).await?;
            }
        })
        .await
        .map_err(|_| rejected(Stage::Dispatch, "deadline-exceeded"))?
        .map_err(adapter_failure(Stage::Dispatch))
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_is_reported_before_opening_the_bundle() {
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let error = check_offline(PathBuf::from("/nonexistent-offline-fixture"), cancelled)
            .await
            .unwrap_err();
        assert_eq!(error.stage, OfflineStage::Bundle);
        assert_eq!(error.code, "cancelled");
    }
}
