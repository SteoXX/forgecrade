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
    staged: crate::bundle::PreparedFiles,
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
            let sidecar = tokio::task::spawn_blocking(linux::sibling_sidecar)
                .await
                .map_err(|_| {
                    OfflineFailure::new(OfflineStage::Sidecar, "sibling-sidecar-unavailable")
                })??;
            let staged = crate::bundle::PreparedFiles::stage(bundle, sidecar, cancellation)
                .await
                .map_err(linux::bundle_failure)?;
            Ok(Self { staged })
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

    /// Recheck the original source after an interrupted role has stopped.
    ///
    /// # Errors
    /// Refuses a changed source, remote, dirty checkout or lost authority.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub async fn verify_role_source(
        state: &std::path::Path,
        intent: &crate::TurnIntent,
        cancel: &CancellationToken,
    ) -> Result<(), crate::ProviderError> {
        linux::verify_source(&state.join("repo"), intent.sha(), cancel)
            .await
            .map_err(|_| crate::ProviderError::Scope)
    }

    /// Observe the original role against its pinned T3 snapshot. No start is issued.
    ///
    /// # Errors
    /// Refuses unavailable, mismatched or unconfirmed sessions.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub async fn confirm_minutes(
        &self,
        state: &std::path::Path,
        proof: &crate::RoleProof,
        cancel: &CancellationToken,
    ) -> Result<(), crate::ProviderError> {
        if self.minutes_snapshot(state, &proof.intent, cancel).await? != proof.receipt {
            return Err(crate::ProviderError::Conflict);
        }
        Ok(())
    }

    /// Reconcile the original completed turn without starting another one.
    ///
    /// # Errors
    /// Refuses unconfirmed shutdown, missing, cancelled or divergent dispatches.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub async fn restore_minutes(
        &self,
        state: &std::path::Path,
        contract: crate::RoleRequest,
        cancel: &CancellationToken,
    ) -> Result<(), crate::ProviderError> {
        let receipt = self
            .minutes_snapshot(state, contract.intent(), cancel)
            .await?;
        let root = state.to_owned();
        tokio::task::spawn_blocking(move || {
            let _guard = crate::OfflineT3Session::fence_idle(&root, false)?;
            let intent = contract.intent();
            if crate::RoleProof::unrecorded_minutes(&root, intent.run())? != contract {
                return Err(crate::ProviderError::Conflict);
            }
            crate::journal::Journal::open(&root)?.store_receipt(intent, &receipt, true)
        })
        .await
        .map_err(|_| crate::ProviderError::Storage)?
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    async fn minutes_snapshot(
        &self,
        state: &std::path::Path,
        intent: &crate::TurnIntent,
        cancel: &CancellationToken,
    ) -> Result<crate::TurnReceipt, crate::ProviderError> {
        if !matches!(intent.role(), "minutes" | "inspect") {
            return Err(crate::ProviderError::Scope);
        }
        Self::verify_role_source(state, intent, cancel).await?;
        let epoch = crate::journal::SessionEpoch::arm(state, intent.clone(), None).await?;
        let adapter = match self.invoice_adapter(state, cancel).await {
            Ok(adapter) => adapter,
            // Launch returns Transport whenever cleanup cannot establish cessation.
            Err(crate::ProviderError::Transport) => return Err(crate::ProviderError::Transport),
            Err(error) => {
                epoch.reaped().await?;
                return Err(error);
            }
        };
        let observed = adapter.inspect_snapshot(intent, cancel).await;
        adapter.into_transport().shutdown().await?;
        epoch.reaped().await?;
        Self::verify_role_source(state, intent, cancel).await?;
        match observed? {
            crate::Observation::Completed(original) => Ok(original),
            _ => Err(crate::ProviderError::Conflict),
        }
    }

    /// Open the pinned networkless peer for an isolated Invoice scheduler.
    /// The caller retains its private workspace until shutdown is confirmed.
    ///
    /// # Errors
    ///
    /// Fails if the fixture repository or the runtime cannot be isolated.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub async fn invoice_adapter(
        &self,
        state: &std::path::Path,
        cancel: &CancellationToken,
    ) -> Result<crate::T3Adapter<crate::OfflineT3Session>, crate::ProviderError> {
        linux::invoice_adapter(
            &self.staged,
            state,
            cancel,
            crate::offline::FixtureProfile::Invoice,
        )
        .await
    }

    /// Open a second isolated scheduler limited to independent Invoice tax jobs.
    ///
    /// # Errors
    /// Rejects unavailable isolation or an occupied runtime.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub async fn invoice_tax_adapter(
        &self,
        state: &std::path::Path,
        cancel: &CancellationToken,
    ) -> Result<crate::T3Adapter<crate::OfflineT3Session>, crate::ProviderError> {
        linux::invoice_adapter(
            &self.staged,
            state,
            cancel,
            crate::offline::FixtureProfile::Tax,
        )
        .await
    }

    /// Run one read-only planner attempt in a dedicated, networkless T3 state.
    /// The caller owns a freshly reproduced project and the durable reservation.
    ///
    /// # Errors
    ///
    /// Refuses unbound roles, expired authority and unverified evidence.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub async fn suggest(
        &self,
        state: tempfile::TempDir,
        intent: crate::TurnIntent,
        lease: crate::DispatchLease,
        message: String,
        cancel: CancellationToken,
        claim: impl Fn() -> Result<(), crate::ProviderError> + Send + Sync + 'static,
    ) -> Result<crate::TurnReceipt, crate::ProviderError> {
        if intent.role() != "suggest" {
            return Err(crate::ProviderError::Scope);
        }
        lease.check()?;
        linux::suggest(
            &self.staged,
            state,
            intent,
            lease,
            crate::roles::Input::Proposal(message),
            cancel,
            std::sync::Arc::new(claim),
        )
        .await
        .map(|(receipt, _)| receipt)
    }

    /// Run one leased synthetic writer or reviewer against a freshly reproduced
    /// private checkout. Only declared scratch outputs survive process shutdown.
    ///
    /// # Errors
    /// Rejects unexpected roles, revoked claims, uncertain results and unbounded output.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub async fn role(
        &self,
        state: tempfile::TempDir,
        request: crate::RoleRequest,
        cancel: CancellationToken,
        claim: impl Fn() -> Result<(), crate::ProviderError> + Send + Sync + 'static,
    ) -> Result<(crate::TurnReceipt, Vec<String>), crate::ProviderError> {
        use crate::ProviderError;
        request.validate()?;
        let intent = request.intent().clone();
        let lease = request.lease();
        if !matches!(
            intent.role(),
            "minutes" | "inspect" | "module" | "examples" | "audit"
        ) {
            return Err(ProviderError::Scope);
        }
        let grants = crate::bridge::file_grants(intent.role())?.ok_or(ProviderError::Scope)?;
        lease.check()?;
        let (receipt, state) = linux::suggest(
            &self.staged,
            state,
            intent,
            lease,
            crate::roles::Input::Task(Box::new(request)),
            cancel,
            std::sync::Arc::new(claim),
        )
        .await?;
        let mut edits = Vec::new();
        for grant in grants.into_iter().filter(|f| f.writable) {
            let path = state.path().join("role-output").join(grant.name);
            let meta = tokio::fs::symlink_metadata(&path)
                .await
                .map_err(|_| ProviderError::Storage)?;
            if !meta.is_file() || meta.len() > 65536 {
                return Err(ProviderError::Scope);
            }
            edits.push(
                tokio::fs::read_to_string(path)
                    .await
                    .map_err(|_| ProviderError::Storage)?,
            );
        }
        lease.check()?;
        Ok((receipt, edits))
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
                OfflineProfile::M2 => linux::m2(&self.staged, cancellation).await,
                OfflineProfile::Invoice => linux::invoice(&self.staged, cancellation).await,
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
        path::{Path, PathBuf},
        process::Stdio,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use crate::{
        DispatchLease, DispatchVersion, M2Adapter, M2Input, M2Snapshot, Observation,
        OfflineT3Session, ProviderAdapter, ProviderError, T3Adapter, TurnIntent, TurnReceipt,
        WorktreeProof,
        bundle::{BundleError, PreparedFiles},
        offline::FixtureProfile,
    };
    use tokio::{
        fs,
        io::{AsyncReadExt, AsyncWriteExt},
        process::Command,
    };
    use tokio_util::sync::CancellationToken;

    use super::{OfflineFailure as Failure, OfflineStage as Stage};

    const OBSERVATION_BUDGET: Duration = Duration::from_secs(30);

    pub(super) fn bundle_failure(error: BundleError) -> Failure {
        match error {
            BundleError::Capacity => Failure::new(Stage::Bundle, "insufficient-storage"),
            BundleError::Contended => Failure::new(Stage::Bundle, "staging-busy"),
            BundleError::Cancelled => Failure::new(Stage::Bundle, "cancelled"),
            BundleError::Unavailable => Failure::new(Stage::Bundle, "bundle-unavailable"),
            BundleError::Digest => Failure::new(Stage::Bundle, "unexpected-runtime-digest"),
            BundleError::Sidecar => Failure::new(Stage::Sidecar, "sibling-sidecar-unavailable"),
        }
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
        Ok(sidecar)
    }

    pub(super) async fn verify_source(
        repo: &Path,
        seed: &str,
        cancel: &CancellationToken,
    ) -> Result<(), Failure> {
        for (args, expected) in [
            (&["rev-parse", "--verify", "HEAD"][..], seed),
            (&["symbolic-ref", "--short", "HEAD"][..], "main"),
            (&["status", "--porcelain"][..], ""),
            (&["remote"][..], ""),
        ] {
            if git(cancel, repo, args)
                .await
                .map_err(adapter_failure(Stage::Evidence))?
                != expected
            {
                return Err(rejected(Stage::Evidence, "source-changed"));
            }
        }
        Ok(())
    }

    struct Fixture {
        state: tempfile::TempDir,
        repo: PathBuf,
        seed: String,
    }

    impl Fixture {
        async fn create(cancel: &CancellationToken) -> Result<Self, Failure> {
            let failure = || Failure::new(Stage::Fixture, "fixture-unavailable");
            let state = tokio::task::spawn_blocking(|| {
                tempfile::Builder::new()
                    .prefix("forgecrade-smoke-")
                    .tempdir_in("/tmp")
            })
            .await
            .map_err(|_| failure())?
            .map_err(|_| failure())?;
            let repo = state.path().join("repo");
            fs::create_dir(&repo).await.map_err(|_| failure())?;
            git(cancel, &repo, &["init", "--template=", "-q", "-b", "main"])
                .await
                .map_err(adapter_failure(Stage::Fixture))?;
            let seed = commit(cancel, &repo, "Synthetic seed", &[])
                .await
                .map_err(adapter_failure(Stage::Fixture))?;
            Ok(Self { state, repo, seed })
        }

        async fn verify_source(&self, cancel: &CancellationToken) -> Result<(), Failure> {
            verify_source(&self.repo, &self.seed, cancel).await
        }

        fn verify(
            &self,
            cancel: &CancellationToken,
        ) -> impl Fn(&WorktreeProof<'_>) -> Result<(), ProviderError> + Send + Sync + 'static
        {
            verifier(self.repo.clone(), cancel)
        }
    }

    fn verifier(
        repo: PathBuf,
        cancel: &CancellationToken,
    ) -> impl Fn(&WorktreeProof<'_>) -> Result<(), ProviderError> + Send + Sync + 'static {
        let cancel = cancel.clone();
        // The adapter runs this synchronous proof callback on its blocking pool.
        let runtime = tokio::runtime::Handle::current();
        move |proof| {
            runtime.block_on(async {
                let common_dir = git(
                    &cancel,
                    proof.path,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )
                .await?;
                if Path::new(&common_dir) != repo.join(".git")
                    || git(&cancel, proof.path, &["rev-parse", "--verify", "HEAD"]).await?
                        != proof.sha
                    || git(&cancel, proof.path, &["symbolic-ref", "--short", "HEAD"]).await?
                        != proof.branch
                {
                    return Err(ProviderError::Scope);
                }
                Ok(())
            })
        }
    }

    pub(super) async fn invoice_adapter(
        files: &PreparedFiles,
        state: &Path,
        cancel: &CancellationToken,
        profile: FixtureProfile,
    ) -> Result<T3Adapter<OfflineT3Session>, ProviderError> {
        let session = OfflineT3Session::launch_prepared(state, files, cancel, profile).await?;
        let journal = session.journal.clone();
        let trees = session.worktrees().to_owned();
        Ok(T3Adapter::prepared(
            session,
            journal,
            trees,
            verifier(state.join("repo"), cancel),
        ))
    }

    async fn bounded_output(
        command: &mut Command,
        cancel: &CancellationToken,
    ) -> Result<String, ProviderError> {
        const LIMIT: u64 = 64 * 1024;
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| ProviderError::Transport)?;
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(ProviderError::Cancelled),
            () = tokio::time::sleep(Duration::from_secs(8)) => Err(ProviderError::Expired),
            result = async {
                let mut bytes = Vec::new();
                child.stdout.take().ok_or(ProviderError::Transport)?.take(LIMIT+1).read_to_end(&mut bytes).await.map_err(|_| ProviderError::Transport)?;
                if bytes.len() as u64 > LIMIT { return Err(ProviderError::Protocol); }
                if !child.wait().await.map_err(|_| ProviderError::Transport)?.success() { return Err(ProviderError::Transport); }
                Ok(String::from_utf8(bytes).map_err(|_| ProviderError::Protocol)?.trim().to_owned())
            } => result,
        };
        if result.is_err()
            && child
                .try_wait()
                .map_err(|_| ProviderError::Transport)?
                .is_none()
        {
            child.kill().await.map_err(|_| ProviderError::Transport)?;
        }
        result
    }

    #[tokio::test]
    async fn slow_and_verbose_children_are_bounded_on_a_single_worker() {
        let cancel = CancellationToken::new();
        let other = cancel.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            other.cancel();
        });
        let result = bounded_output(Command::new("/usr/bin/sleep").arg("3"), &cancel).await;
        timer.await.unwrap();
        assert!(matches!(result, Err(ProviderError::Cancelled)));
        assert!(matches!(
            bounded_output(&mut Command::new("/usr/bin/yes"), &CancellationToken::new()).await,
            Err(ProviderError::Protocol)
        ));
    }

    async fn git(
        cancel: &CancellationToken,
        path: &Path,
        args: &[&str],
    ) -> Result<String, ProviderError> {
        bounded_output(
            Command::new("/usr/bin/git")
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
                .args(args),
            cancel,
        )
        .await
    }

    async fn commit(
        cancel: &CancellationToken,
        path: &Path,
        message: &str,
        files: &[&str],
    ) -> Result<String, ProviderError> {
        if !files.is_empty() {
            let mut args = vec!["add", "--"];
            args.extend_from_slice(files);
            git(cancel, path, &args).await?;
        }
        git(
            cancel,
            path,
            &["commit", "-q", "--allow-empty", "-m", message],
        )
        .await?;
        git(cancel, path, &["rev-parse", "--verify", "HEAD"]).await
    }

    fn rejected(stage: Stage, reason: &'static str) -> Failure {
        Failure::new(stage, reason)
    }

    fn adapter_failure(stage: Stage) -> impl FnOnce(ProviderError) -> Failure {
        move |error| {
            rejected(
                stage,
                match error {
                    ProviderError::StagingBusy => "staging-busy",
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
        files: &PreparedFiles,
        cancel: &CancellationToken,
    ) -> Result<usize, Failure> {
        let fixture = Fixture::create(cancel).await?;
        let input = M2Input::new(&fixture.seed).map_err(adapter_failure(Stage::Fixture))?;
        let fixture_ref = &fixture;
        let open = |stage| async move {
            let session = OfflineT3Session::launch_prepared(
                fixture_ref.state.path(),
                files,
                cancel,
                FixtureProfile::M2,
            )
            .await
            .map_err(adapter_failure(stage))?;
            let worktrees = session.worktrees().to_owned();
            let journal = session.journal.clone();
            Ok::<_, Failure>(M2Adapter::prepared(
                session,
                journal,
                worktrees,
                fixture_ref.verify(cancel),
            ))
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
        first
            .into_transport()
            .shutdown()
            .await
            .map_err(adapter_failure(Stage::Shutdown))?;
        let binding = result
            .map_err(|_| rejected(Stage::Dispatch, "deadline-exceeded"))?
            .map_err(adapter_failure(Stage::Dispatch))?;
        fixture.verify_source(cancel).await?;

        let reopened = open(Stage::Restart).await?;
        let deny_send = &mut || Err(ProviderError::Conflict);
        let recovered = reopened.submit(&input, deny_send, cancel).await;
        reopened
            .into_transport()
            .shutdown()
            .await
            .map_err(adapter_failure(Stage::Shutdown))?;
        if recovered.map_err(adapter_failure(Stage::Recovery))? != M2Snapshot::Completed(binding) {
            return Err(rejected(Stage::Recovery, "snapshot-changed"));
        }
        fixture.verify_source(cancel).await?;
        Ok(1)
    }

    pub(super) async fn suggest(
        files: &PreparedFiles,
        state: tempfile::TempDir,
        intent: TurnIntent,
        lease: DispatchLease,
        input: crate::roles::Input,
        cancel: CancellationToken,
        claim: crate::broker::Claim,
    ) -> Result<(TurnReceipt, tempfile::TempDir), ProviderError> {
        let fixture = Fixture {
            repo: state.path().join("repo"),
            seed: intent.sha().to_owned(),
            state,
        };
        fixture
            .verify_source(&cancel)
            .await
            .map_err(|_| ProviderError::Scope)?;
        let message = match &input {
            crate::roles::Input::Proposal(text) => text.clone(),
            crate::roles::Input::Task(_) => "Execute the authorized synthetic role only.".into(),
        };
        let durable = match &input {
            crate::roles::Input::Task(request)
                if matches!(intent.role(), "minutes" | "inspect") =>
            {
                Some(request.clone())
            }
            _ => None,
        };
        let grant = crate::broker::Grant::new(
            input,
            intent.clone(),
            lease,
            std::sync::Arc::new(fixture.verify(&cancel)),
            claim,
        );
        let stop = grant.stop.clone();
        let epoch = if let Some(contract) = durable.clone() {
            Some(
                crate::journal::SessionEpoch::arm(
                    fixture.state.path(),
                    intent.clone(),
                    Some(contract),
                )
                .await?,
            )
        } else {
            None
        };
        let session = OfflineT3Session::launch_bound(
            fixture.state.path(),
            files,
            &cancel,
            FixtureProfile::Invoice,
            Some(grant),
        )
        .await?;
        let journal = session.journal.clone();
        let trees = session.worktrees().to_owned();
        let adapter = T3Adapter::prepared(session, journal, trees, fixture.verify(&cancel));
        let result = tokio::time::timeout(OBSERVATION_BUDGET, async {
            let mut observed = adapter
                .start(&intent, &message, &mut || Ok(lease), &cancel)
                .await?;
            loop {
                match observed {
                    Observation::Completed(receipt) => return Ok(receipt),
                    Observation::Stopped => return Err(ProviderError::Cancelled),
                    Observation::Pending | Observation::Uncertain => {}
                }
                lease.check()?;
                tokio::time::sleep(Duration::from_millis(100)).await;
                observed = adapter.observe(&intent, &cancel).await?;
            }
        })
        .await
        .unwrap_or(Err(ProviderError::Expired));
        // A failed observation or disk write is not a request to revoke a turn.
        // Session teardown below is mandatory independently of turn cancellation.
        if result.is_err() && cancel.is_cancelled() {
            // Even a lost interrupt reply is followed by mandatory full session shutdown.
            let _interrupt = tokio::time::timeout(
                Duration::from_secs(3),
                adapter.interrupt(&intent, &CancellationToken::new()),
            )
            .await;
        }
        // Preserve the original attested answer before tearing down the peer.
        // Never skip shutdown if the private evidence cannot be synchronized.
        let stored = if let (Ok(receipt), Some(request)) = (&result, durable) {
            let root = fixture.state.path().to_owned();
            let receipt = receipt.clone();
            tokio::task::spawn_blocking(move || {
                let mut edits = Vec::new();
                let grants = crate::bridge::file_grants(request.intent().role())?
                    .ok_or(ProviderError::Scope)?;
                for grant in grants.into_iter().filter(|g| g.writable) {
                    let path = root.join("role-output").join(grant.name);
                    let meta =
                        std::fs::symlink_metadata(&path).map_err(|_| ProviderError::Storage)?;
                    if !meta.is_file() || meta.len() > 65536 {
                        return Err(ProviderError::Scope);
                    }
                    std::fs::File::open(&path)
                        .and_then(|f| f.sync_all())
                        .map_err(|_| ProviderError::Storage)?;
                    edits.push(std::fs::read_to_string(path).map_err(|_| ProviderError::Storage)?);
                }
                if !edits.is_empty() {
                    std::fs::File::open(root.join("role-output"))
                        .and_then(|f| f.sync_all())
                        .map_err(|_| ProviderError::Storage)?;
                }
                crate::RoleProof {
                    intent: request.intent().clone(),
                    attestation: Some(request.attest(&receipt, &edits)?),
                    receipt,
                }
                .attest_completion(&root)
            })
            .await
            .unwrap_or(Err(ProviderError::Storage))
        } else {
            Ok(())
        };
        adapter.into_transport().shutdown().await?;
        if let Some(epoch) = epoch {
            epoch.reaped().await?;
        }
        stored?;
        if let Some(code) = stop.get() {
            if result.is_ok() {
                return Err(ProviderError::Conflict);
            }
            return Err(ProviderError::Stopped(*code));
        }
        let receipt = result?;
        fixture
            .verify_source(&cancel)
            .await
            .map_err(|_| ProviderError::Scope)?;
        lease.check()?;
        Ok((receipt, fixture.state))
    }

    pub(super) async fn invoice(
        files: &PreparedFiles,
        cancel: &CancellationToken,
    ) -> Result<usize, Failure> {
        let fixture = Fixture::create(cancel).await?;
        let staging = fixture.state.path().join("candidate");
        let candidate_path = staging
            .to_str()
            .ok_or_else(|| rejected(Stage::Fixture, "fixture-unavailable"))?;
        git(
            cancel,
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
        .await
        .map_err(adapter_failure(Stage::Fixture))?;
        let fixture_ref = &fixture;
        let open = |stage| async move {
            invoice_adapter(
                files,
                fixture_ref.state.path(),
                cancel,
                FixtureProfile::Invoice,
            )
            .await
            .map_err(adapter_failure(stage))
        };
        let adapter = open(Stage::Launch).await?;
        let produced = invoice_turns(&adapter, &fixture.seed, &staging, cancel).await;
        adapter
            .into_transport()
            .shutdown()
            .await
            .map_err(adapter_failure(Stage::Shutdown))?;
        let produced = produced?;
        fixture.verify_source(cancel).await?;

        // Remove each app-side receipt before restart so recovery must read
        // every original turn from T3 and revalidate the corresponding worktree.
        for (intent, _) in &produced {
            fs::remove_file(
                fixture
                    .state
                    .path()
                    .join("t3-receipts")
                    .join(format!("{}.receipt", intent.key())),
            )
            .await
            .map_err(|_| rejected(Stage::Recovery, "receipt-unavailable"))?;
        }
        let reopened = open(Stage::Restart).await?;
        let recovered = async {
            for (intent, before) in &produced {
                let recovered = reopened
                    .observe(intent, cancel)
                    .await
                    .map_err(adapter_failure(Stage::Recovery))?;
                if recovered != Observation::Completed(before.clone()) {
                    return Err(rejected(Stage::Recovery, "snapshot-changed"));
                }
            }
            Ok(())
        }
        .await;
        reopened
            .into_transport()
            .shutdown()
            .await
            .map_err(adapter_failure(Stage::Shutdown))?;
        recovered?;
        fixture.verify_source(cancel).await?;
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
                let mut file = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(staging.join(name))
                    .await
                    .map_err(|_| rejected(Stage::Evidence, "fixture-artifact-unavailable"))?;
                file.write_all(format!("{}\n", receipt.output()).as_bytes())
                    .await
                    .map_err(|_| rejected(Stage::Evidence, "fixture-artifact-unavailable"))?;
                file.sync_all()
                    .await
                    .map_err(|_| rejected(Stage::Evidence, "fixture-artifact-unavailable"))?;
            }
            let changed: &[&str] = match role {
                "tax-1" => &["net.txt", "tax.txt"],
                "total-1" => &["total.txt"],
                _ => &[],
            };
            if !changed.is_empty() {
                source = commit(cancel, staging, "Synthetic result", changed)
                    .await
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
