//! Operations on a Rust-owned Minutes fixture.

use crate::journal::{self, Evaluation, Event, Journal, Phase};
use crate::{
    MinutesError, MinutesEvidence, MinutesGate, MinutesProject, MinutesStatus, MinutesView,
};
use forgecrade_domain::{Choice, Digest, Sha};
use forgecrade_git::{
    Attribution, CheckoutSnapshot, Delivery, Edit, GitEvidence, IsolatedRepository,
};
use forgecrade_runtime::run_minutes;
use sha2::{Digest as _, Sha256};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const NAMES: &[&str] = &["format.mjs", "format.test.mjs"];
pub(crate) const SEED: &[u8] =
    b"export function formatMinutes(minutes) { return String(minutes) }\n";
pub(crate) const SEED_TEST: &[u8] = b"// Add regression tests here.\n";
pub(crate) const LOCAL_DRAFT: &[u8] =
    b"export function formatMinutes(minutes) { return String(minutes) }\n// Local draft\n";
const IMPLEMENTATION: &str = "export function formatMinutes(minutes) {\n  const pad = (value) => String(value).padStart(2, '0')\n  return pad(Math.floor(minutes / 60)) + ':' + pad(minutes % 60)\n}\n";
const REGRESSION: &str = "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {formatMinutes} from './format.mjs'\ntest('zero', () => assert.equal(formatMinutes(0), '00:00'))\ntest('hour boundary', () => assert.equal(formatMinutes(65), '01:05'))\ntest('upper boundary', () => assert.equal(formatMinutes(5999), '99:59'))\n";
pub(crate) const CHECK_DEADLINE: Duration = Duration::from_secs(8);

/// A private synthetic fixture and a durable authorization history.
#[derive(Clone, Debug)]
pub struct Minutes {
    root: PathBuf,
    binding: Option<std::sync::Arc<crate::legacy::Binding>>,
    writer: forgecrade_t3::MinutesWriter,
    #[cfg(test)]
    fail_review_save: bool,
    #[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
    fail_attestation: Option<&'static str>,
    #[cfg(test)]
    clock: Option<u64>,
}

impl Minutes {
    /// Open a dedicated state directory under an existing trusted parent.
    ///
    /// # Errors
    ///
    /// Refuses symbolic links, absent parents and non-directory state paths.
    pub fn open(root: &Path) -> Result<Self, MinutesError> {
        let parent = root.parent().ok_or(MinutesError::State)?.canonicalize()?;
        let root = parent.join(root.file_name().ok_or(MinutesError::State)?);
        match forgecrade_platform::private_directory().create(&root) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
        verify_root(&root)?;
        Ok(Self {
            root,
            binding: None,
            writer: forgecrade_t3::MinutesWriter::default(),
            #[cfg(test)]
            fail_review_save: false,
            #[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
            fail_attestation: None,
            #[cfg(test)]
            clock: None,
        })
    }

    /// Reconnect only the original operational project for this in-memory session.
    pub fn reassociate(mut self, project: MinutesProject) -> Result<Self, MinutesError> {
        verify_root(&self.root)?;
        let _owner = journal::lease(&self.root)?;
        let binding = crate::legacy::bind(&self.root, project)?;
        self.binding = Some(std::sync::Arc::new(binding));
        Ok(self)
    }

    /// Create the fixed local fixture once and record the scoped base.
    ///
    /// # Errors
    ///
    /// Fails if another owner is active or if the managed state cannot be verified.
    pub fn register(&self) -> Result<MinutesView, MinutesError> {
        verify_root(&self.root)?;
        let _owner = journal::lease(&self.root)?;
        if journal::load(&self.root)?.is_some() || crate::legacy::exists(&self.root)? {
            drop(_owner);
            return Ok(self.view());
        }
        let repo = IsolatedRepository::create(&self.root.join("repo"))?;
        let base = repo.seed(
            &[("format.mjs", SEED), ("format.test.mjs", SEED_TEST)],
            "Minutes seed",
        )?;
        let base = base.parse::<Sha>().map_err(|_| MinutesError::State)?;
        let path = repo.repository().path();
        let mut draft = tempfile::NamedTempFile::new_in(path)?;
        draft.write_all(LOCAL_DRAFT)?;
        draft.as_file().sync_all()?;
        draft
            .persist(path.join(NAMES[0]))
            .map_err(|_| MinutesError::State)?;
        let record = Journal {
            version: 1,
            project: MinutesProject {
                run: Uuid::new_v4(),
                base,
            },
            identity: repo.repository().identity().to_owned(),
            index_hash: hash(&index_bytes(path)?),
            events: Vec::new(),
            checkpoint: None,
        };
        verify_draft(&repo, &record)?;
        journal::save(&self.root, &record)?;
        Ok(self.view())
    }

    /// Read the fixture and observe any existing delivery without dispatch.
    pub fn view(&self) -> MinutesView {
        self.read_view()
            .unwrap_or_else(|_| MinutesView::new(MinutesStatus::Paused))
    }

    fn read_view(&self) -> Result<MinutesView, MinutesError> {
        verify_root(&self.root)?;
        let Some(record) = journal::load(&self.root)? else {
            let mut view = crate::legacy::view(&self.root)?;
            if view.reassociation_available
                && let Some(binding) = &self.binding
            {
                if binding.current(&self.root).is_ok() {
                    view.gate = Some(binding.gate);
                    view.status = MinutesStatus::Review;
                    view.reassociation_available = false;
                } else {
                    view.status = MinutesStatus::Invalidated;
                }
            }
            return Ok(view);
        };
        let mut view = MinutesView::new(MinutesStatus::Paused);
        view.project = Some(record.project);
        match record.phase()? {
            Phase::Registered => {
                if let Ok(repo) = self.repo(&record) {
                    if verify_draft(&repo, &record).is_ok() {
                        view.status = MinutesStatus::Registered;
                    } else {
                        view.draft_changed = true;
                    }
                }
            }
            Phase::Started => {
                if journal::active(&self.root) {
                    view.status = MinutesStatus::Running;
                } else if let Some(stage) = &record.checkpoint {
                    view.evidence = stage.qa.clone();
                    if let Some(review) = &stage.review
                        && let Some(candidate) = stage.candidate
                        && let Some((false, reason)) =
                            forgecrade_domain::review_verdict(review.receipt.output(), candidate)
                    {
                        view.status = MinutesStatus::Failed;
                        view.veto = Some(crate::ReviewVeto {
                            sha: candidate,
                            reason: reason.and_then(|r| {
                                serde_json::from_value(serde_json::to_value(r).ok()?).ok()
                            }),
                        });
                    } else {
                        view.offline_recovery = !stage.claimed
                            || stage.review.is_some()
                            || self.pending_answer(&record);
                    }
                } else {
                    view.offline_recovery = self.pending_answer(&record);
                }
                if let Some(Event::Started {
                    at, offline: true, ..
                }) = record.events.first()
                    && self.role_time()? >= at.saturating_add(300_000)
                {
                    view.offline_recovery = false;
                }
            }
            Phase::Evaluated(evaluation) => {
                view.evidence = Some(evaluation.evidence.clone());
                if let Some(Event::Evaluated {
                    roles: Some(roles), ..
                }) = record.events.get(1)
                    && let Some(rejection) = roles.review.receipt.output().strip_prefix("REJECT ")
                {
                    let reason = rejection.split_once(' ').and_then(|(_, code)| {
                        serde_json::from_value(serde_json::Value::String(code.into())).ok()
                    });
                    view.veto = Some(crate::ReviewVeto {
                        sha: evaluation.evidence.candidate,
                        reason,
                    });
                }
                view.status = self.evaluated_status(&record, &evaluation, &mut view);
            }
        }
        Ok(view)
    }

    fn evaluated_status(
        &self,
        record: &Journal,
        evaluation: &Evaluation<'_>,
        view: &mut MinutesView,
    ) -> MinutesStatus {
        let candidate = evaluation.evidence.candidate;
        if evaluation.decision == Some(Choice::Reject) {
            return MinutesStatus::Rejected;
        }
        if evaluation.decision == Some(Choice::Approve) {
            return match self.repo(record) {
                Ok(repo) => {
                    view.draft_changed = verify_draft(&repo, record).is_err();
                    if repo
                        .repository()
                        .confirm_minutes(
                            record.project.run,
                            candidate.as_str(),
                            record.project.base.as_str(),
                        )
                        .is_ok()
                    {
                        MinutesStatus::Delivered
                    } else {
                        MinutesStatus::Uncertain
                    }
                }
                Err(_) => MinutesStatus::Uncertain,
            };
        }
        let Some(gate) = evaluation.gate else {
            return MinutesStatus::Failed;
        };
        let Ok(at) = now() else {
            return MinutesStatus::Paused;
        };
        if at >= gate.expires_at {
            return MinutesStatus::Expired;
        }
        if self
            .repo(record)
            .and_then(|repo| verify_candidate(&repo, record, evaluation))
            .is_err()
        {
            view.draft_changed = self
                .repo(record)
                .is_ok_and(|repo| verify_draft(&repo, record).is_err());
            return MinutesStatus::Invalidated;
        }
        if now().map_or(true, |at| at >= gate.expires_at) {
            return MinutesStatus::Expired;
        }
        view.gate = Some(gate);
        MinutesStatus::Review
    }

    /// Authorize and execute the closed synthetic workflow once.
    ///
    /// # Errors
    ///
    /// A mismatched project, missing sandbox or uncertain execution pauses the fixture.
    pub async fn start(
        &self,
        project: MinutesProject,
        cancel: CancellationToken,
    ) -> Result<MinutesView, MinutesError> {
        let minutes = self.clone();
        let runtime = Handle::current();
        tokio::task::spawn_blocking(move || {
            minutes.execute(project, &cancel, &runtime, None, || {})
        })
        .await
        .map_err(|_| MinutesError::Interrupted)?
    }

    /// Choose the synthetic author before the first turn. Existing evidence
    /// always determines the writer on recovery.
    #[must_use]
    pub fn with_writer(mut self, writer: forgecrade_t3::MinutesWriter) -> Self {
        self.writer = writer;
        self
    }

    /// Authorize exactly one isolated author and one independent reviewer.
    ///
    /// # Errors
    /// An unavailable runtime or uncertain result cannot fall back to local execution.
    pub async fn start_offline(
        &self,
        project: MinutesProject,
        bundle: PathBuf,
        cancel: CancellationToken,
    ) -> Result<MinutesView, MinutesError> {
        let _guard = cancel.clone().drop_guard();
        let minutes = self.clone();
        let peer = forgecrade_t3::OfflineCheck::prepare(bundle, &cancel)
            .await
            .map_err(|_| MinutesError::Interrupted)?;
        let runtime = Handle::current();
        tokio::task::spawn_blocking(move || {
            minutes.execute(project, &cancel, &runtime, Some(&peer), || {})
        })
        .await
        .map_err(|_| MinutesError::Interrupted)?
    }

    fn role_time(&self) -> Result<u64, MinutesError> {
        #[cfg(test)]
        if let Some(at) = self.clock {
            return Ok(at);
        }
        now()
    }

    fn pending_answer(&self, history: &Journal) -> bool {
        let [
            Event::Started {
                implementer,
                reviewer,
                offline: true,
                ..
            },
        ] = history.events.as_slice()
        else {
            return false;
        };
        let (id, role, sha) = if let Some(stage) = &history.checkpoint {
            let Some(sha) = stage.candidate else {
                return false;
            };
            (*reviewer, "inspect", sha)
        } else {
            (*implementer, "minutes", history.project.base)
        };
        self.idle_role(id)
            .and_then(|_owner| {
                self.read_answer(id, role, sha).map(|_| ()).or_else(|_| {
                    let request =
                        forgecrade_t3::RoleProof::unrecorded_minutes(&self.pending_root(id)?, id)
                            .map_err(|_| MinutesError::State)?;
                    if request.intent().sha() != sha.as_str() || request.intent().role() != role {
                        return Err(MinutesError::State);
                    }
                    Ok(())
                })
            })
            .is_ok()
    }

    // Called with the journal lease and, for new retirements, the exact
    // stopped session fenced and its checkpoint compared byte for byte.
    fn retire(
        &self,
        id: Uuid,
        after_rename: impl FnOnce() -> Result<(), MinutesError>,
    ) -> Result<(), MinutesError> {
        let pending = self.root.join(format!("pending-{id}"));
        let retired = self.root.join(format!("retired-{id}"));
        if pending.try_exists()? {
            if retired.try_exists()? {
                return Err(MinutesError::State);
            }
            fs::rename(&pending, &retired)?;
            #[cfg(unix)]
            File::open(&self.root)?.sync_all()?;
            after_rename()?;
        }
        if retired.try_exists()? {
            verify_root(&retired)?;
            fs::remove_dir_all(retired)?;
            #[cfg(unix)]
            File::open(&self.root)?.sync_all()?;
        }
        Ok(())
    }

    fn pending_root(&self, id: Uuid) -> Result<PathBuf, MinutesError> {
        let parent = self.root.join(format!("pending-{id}"));
        verify_root(&parent)?;
        let mut dirs = fs::read_dir(&parent)?;
        let state = dirs.next().ok_or(MinutesError::State)??.path();
        if dirs.next().is_some() {
            return Err(MinutesError::State);
        }
        verify_root(&state)?;
        Ok(state)
    }

    fn idle_role(&self, id: Uuid) -> Result<Box<dyn Send>, MinutesError> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            let state = self.pending_root(id)?;
            let fence = forgecrade_t3::OfflineT3Session::fence_idle(&state, false)
                .map_err(|_| MinutesError::Interrupted)?;
            forgecrade_t3::RoleProof::stopped_minutes(&state, id)
                .map_err(|_| MinutesError::Interrupted)?;
            Ok(Box::new(fence))
        }
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let _ = id;
            Err(MinutesError::Interrupted)
        }
    }

    /// Inspect a fully attested, stopped role before the workflow checkpoint.
    /// No snapshot launch, repair or publication is performed.
    ///
    /// # Errors
    /// Refuses unconfirmed cessation or incomplete evidence.
    pub fn archived_role(
        &self,
        id: Uuid,
        role: &str,
        sha: Sha,
    ) -> Result<(forgecrade_t3::RoleProof, Vec<String>), MinutesError> {
        let _owner = self.idle_role(id)?;
        // The atomic answer and its original digest suffice for inert history.
        // Missing standalone files still require observation before operational use.
        let (proof, edits, _) = self.read_answer(id, role, sha)?;
        Ok((proof, edits))
    }

    fn read_answer(
        &self,
        id: Uuid,
        role: &str,
        sha: Sha,
    ) -> Result<(forgecrade_t3::RoleProof, Vec<String>, bool), MinutesError> {
        let state = self.pending_root(id)?;
        let intent = forgecrade_t3::TurnIntent::new(
            &format!("{id}-{role}"),
            sha.as_str(),
            forgecrade_t3::DispatchVersion::Scoped,
        )
        .map_err(|_| MinutesError::State)?;
        let mut edits = Vec::new();
        if role == "minutes" {
            for name in NAMES {
                edits.push(
                    String::from_utf8(read_bytes(&state.join("role-output").join(name), 65536)?)
                        .map_err(|_| MinutesError::State)?,
                );
            }
        }
        let (proof, missing) = forgecrade_t3::RoleProof::pending_minutes(&state, intent, &edits)
            .map_err(|_| MinutesError::State)?;
        Ok((proof, edits, missing))
    }

    fn execute(
        &self,
        project: MinutesProject,
        cancel: &CancellationToken,
        runtime: &Handle,
        peer: Option<&forgecrade_t3::OfflineCheck>,
        boundary: impl Fn(),
    ) -> Result<MinutesView, MinutesError> {
        verify_root(&self.root)?;
        let _owner = journal::lease(&self.root)?;
        let mut history = journal::load(&self.root)?.ok_or(MinutesError::Stale)?;
        if project != history.project {
            return Err(MinutesError::Stale);
        }
        let recovering =
            peer.is_some() && (history.checkpoint.is_some() || self.pending_answer(&history));
        if !matches!(history.phase()?, Phase::Registered) && !recovering {
            drop(_owner);
            return Ok(self.view());
        }
        if cancel.is_cancelled() {
            return Err(MinutesError::Interrupted);
        }
        let repo = self.repo(&history)?;
        verify_draft(&repo, &history)?;
        if cancel.is_cancelled() {
            return Err(MinutesError::Interrupted);
        }
        let (implementer, reviewer, at) = if recovering {
            let [
                Event::Started {
                    implementer,
                    reviewer,
                    at,
                    offline: true,
                },
            ] = history.events.as_slice()
            else {
                return Err(MinutesError::State);
            };
            (*implementer, *reviewer, *at)
        } else {
            let ids = (Uuid::new_v4(), Uuid::new_v4(), now()?);
            history.events.push(Event::Started {
                offline: peer.is_some(),
                at: ids.2,
                implementer: ids.0,
                reviewer: ids.1,
            });
            journal::save(&self.root, &history)?;
            ids
        };
        let remaining = || {
            if cancel.is_cancelled() {
                return Err(MinutesError::Interrupted);
            }
            if peer.is_none() {
                return Ok(CHECK_DEADLINE);
            }
            let ms = at.saturating_add(300_000).saturating_sub(self.role_time()?);
            if ms == 0 {
                return Err(MinutesError::Interrupted);
            }
            Ok(CHECK_DEADLINE.min(Duration::from_millis(ms)))
        };
        remaining()?;
        let guard = || {
            boundary();
            remaining()
                .map(|_| ())
                .map_err(|_| forgecrade_git::GitError::StaleApproval)
        };
        let checked = |e| {
            if remaining().is_err() {
                MinutesError::Interrupted
            } else {
                MinutesError::Git(e)
            }
        };
        let checkpoint = |history: &mut Journal,
                          change: &dyn Fn(&mut crate::MinutesCheckpoint)|
         -> Result<(), MinutesError> {
            journal::still_current(&self.root, history)?;
            let stage = history.checkpoint.as_mut().ok_or(MinutesError::State)?;
            change(stage);
            stage.at = now()?;
            journal::save(&self.root, history)
        };
        let author = if peer.is_some() {
            None
        } else {
            Some(
                repo.checkout_guarded(implementer, project.base.as_str(), &guard)
                    .map_err(checked)?,
            )
        };
        let files = repo.repository().read_flat(project.base.as_str(), NAMES)?;
        let [seed, seed_test] = files.as_slice() else {
            return Err(MinutesError::State);
        };
        let dispatch = |history: &Journal,
                        peer: &forgecrade_t3::OfflineCheck,
                        id: Uuid,
                        role: &str,
                        sha: Sha,
                        token: u64,
                        checks: Option<forgecrade_t3::MinutesChecks>|
         -> Result<(forgecrade_t3::RoleProof, Vec<String>), MinutesError> {
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            {
                let _ = (history, at, peer, id, role, sha, token, checks);
                Err(MinutesError::Interrupted)
            }
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                use forgecrade_t3::{
                    DispatchLease, DispatchVersion, ProviderError, RoleProof, TurnIntent,
                };
                guard().map_err(checked)?;
                let intent = TurnIntent::new(
                    &format!("{id}-{role}"),
                    sha.as_str(),
                    DispatchVersion::Scoped,
                )
                .map_err(|_| MinutesError::State)?;
                let lease = DispatchLease::new(token, at.saturating_add(300_000))
                    .map_err(|_| MinutesError::State)?;
                let parent = self.root.join(format!("pending-{id}"));
                forgecrade_platform::private_directory().create(&parent)?;
                let mut state = tempfile::Builder::new()
                    .prefix("role-")
                    .tempdir_in(&parent)?;
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(state.path(), fs::Permissions::from_mode(0o700))?;
                state.disable_cleanup(true);
                File::open(&parent)?.sync_all()?;
                File::open(&self.root)?.sync_all()?;
                remaining()?;
                let isolated = IsolatedRepository::create(&state.path().join("repo"))?;
                remaining()?;
                isolated.reproduce_flat(repo.repository(), sha.as_str(), NAMES)?;
                let (root, snapshot, stop) = (self.root.clone(), history.clone(), cancel.clone());
                let writer = history.checkpoint.as_ref().map_or(Some(self.writer), |s| {
                    s.author
                        .attestation
                        .as_ref()
                        .and_then(|a| a.request().minutes_writer())
                });
                let request = forgecrade_t3::RoleRequest::minutes_job(
                    intent.clone(),
                    lease,
                    project.run,
                    project.base,
                    writer,
                    writer.and(checks),
                )
                .map_err(|_| MinutesError::State)?;
                #[cfg(test)]
                if let Some(suffix) = self.fail_attestation {
                    let dir = state.path().join("t3-receipts");
                    forgecrade_platform::private_directory().create(&dir)?;
                    fs::create_dir(dir.join(format!("{}.{suffix}", intent.key())))?;
                }
                let (receipt, edits) = runtime
                    .block_on(
                        peer.role(state, request.clone(), cancel.child_token(), move || {
                            journal::still_current(&root, &snapshot)
                                .map_err(|_| ProviderError::Conflict)?;
                            if stop.is_cancelled()
                                || now().map_or(true, |t| t >= at.saturating_add(300_000))
                            {
                                return Err(ProviderError::Cancelled);
                            }
                            Ok(())
                        }),
                    )
                    .map_err(|_| MinutesError::Interrupted)?;
                let attestation = Some(
                    request
                        .attest(&receipt, &edits)
                        .map_err(|_| MinutesError::State)?,
                );
                Ok((
                    RoleProof {
                        intent,
                        receipt,
                        attestation,
                    },
                    edits,
                ))
            }
        };
        let consume = |history: &Journal, id: Uuid, role: &str, sha: Sha| {
            let owner = self.idle_role(id)?;
            let (owner, answer, restored) = match self.read_answer(id, role, sha) {
                Ok(answer) => (owner, answer, false),
                #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                Err(_) => {
                    let state = self.pending_root(id)?;
                    let request = forgecrade_t3::RoleProof::unrecorded_minutes(&state, id)
                        .map_err(|_| MinutesError::State)?;
                    if !request.matches_minutes(project.run, project.base, at)
                        || request.intent().sha() != sha.as_str()
                        || request.intent().role() != role
                    {
                        return Err(MinutesError::State);
                    }
                    journal::still_current(&self.root, history)?;
                    verify_draft(&repo, history)?;
                    remaining()?;
                    drop(owner);
                    runtime
                        .block_on(
                            peer.ok_or(MinutesError::State)?
                                .restore_minutes(&state, request, cancel),
                        )
                        .map_err(|_| MinutesError::Interrupted)?;
                    (self.idle_role(id)?, self.read_answer(id, role, sha)?, true)
                }
                #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
                Err(e) => return Err(e),
            };
            let (proof, edits, missing) = answer;
            let record = proof.attestation.as_ref().ok_or(MinutesError::State)?;
            if !record
                .request()
                .matches_minutes(project.run, project.base, at)
            {
                return Err(MinutesError::State);
            }
            proof
                .verify(id, role, sha.as_str(), at, self.role_time()?)
                .map_err(|_| MinutesError::State)?;
            let owner = if missing && !restored {
                #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                {
                    drop(owner);
                    remaining()?;
                    runtime
                        .block_on(peer.ok_or(MinutesError::State)?.confirm_minutes(
                            &self.pending_root(id)?,
                            &proof,
                            cancel,
                        ))
                        .map_err(|_| MinutesError::Interrupted)?;
                    let fence = self.idle_role(id)?;
                    let (again, after, _) = self.read_answer(id, role, sha)?;
                    if again != proof || after != edits {
                        return Err(MinutesError::State);
                    }
                    fence
                }
                #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
                return Err(MinutesError::Interrupted);
            } else {
                owner
            };
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            runtime
                .block_on(forgecrade_t3::OfflineCheck::verify_role_source(
                    &self.pending_root(id)?,
                    &proof.intent,
                    cancel,
                ))
                .map_err(|_| MinutesError::State)?;
            journal::still_current(&self.root, history)?;
            verify_draft(&repo, history)?;
            remaining()?;
            if missing {
                proof
                    .attest_completion(&self.pending_root(id)?)
                    .map_err(|_| MinutesError::State)?;
            }
            Ok::<_, MinutesError>((owner, proof, edits))
        };
        // The workflow save and directory removal are distinct durable
        // boundaries. A restart in between must re-fence the original owner
        // and compare the saved result before deleting anything or advancing.
        if let Some(stage) = &history.checkpoint {
            let retire = |id, role: &str, sha, saved: &forgecrade_t3::RoleProof| {
                let pending = self.root.join(format!("pending-{id}"));
                if pending.try_exists()? {
                    let (_owner, proof, _) = consume(&history, id, role, sha)?;
                    if proof != *saved {
                        return Err(MinutesError::State);
                    }
                    guard().map_err(checked)?;
                    self.retire(id, || guard().map_err(checked))?;
                } else if self.root.join(format!("retired-{id}")).try_exists()? {
                    self.retire(id, || Ok(()))?;
                }
                Ok::<_, MinutesError>(())
            };
            retire(implementer, "minutes", project.base, &stage.author)?;
            if let Some(review) = &stage.review {
                retire(
                    reviewer,
                    "inspect",
                    stage.candidate.ok_or(MinutesError::State)?,
                    review,
                )?;
            }
        }
        let changes_path = self.root.join("author-changes-v1.json");
        if let Some(peer) = peer
            && history.checkpoint.is_none()
        {
            if !recovering {
                dispatch(
                    &history,
                    peer,
                    implementer,
                    "minutes",
                    project.base,
                    1,
                    None,
                )?;
            }
            let (_owner, author, edits) = consume(&history, implementer, "minutes", project.base)?;
            let [code, tests] = edits.as_slice() else {
                return Err(MinutesError::State);
            };
            let changes = change_digests(code.as_bytes(), tests.as_bytes())?;
            let mut stage = tempfile::NamedTempFile::new_in(&self.root)?;
            serde_json::to_writer(&mut stage, &edits).map_err(|_| MinutesError::State)?;
            stage.as_file().sync_all()?;
            if changes_path.try_exists()? {
                if read_bytes(&changes_path, 131072).map_err(|_| MinutesError::State)?
                    != serde_json::to_vec(&edits).map_err(|_| MinutesError::State)?
                {
                    return Err(MinutesError::State);
                }
            } else {
                stage
                    .persist_noclobber(&changes_path)
                    .map_err(|_| MinutesError::State)?;
            }
            journal::still_current(&self.root, &history)?;
            history.checkpoint = Some(Box::new(crate::MinutesCheckpoint {
                run: project.run,
                author,
                changes,
                candidate: None,
                qa: None,
                qualified: false,
                claimed: false,
                review: None,
                at: now()?,
            }));
            journal::save(&self.root, &history)?;
            guard().map_err(checked)?;
            self.retire(implementer, || guard().map_err(checked))?;
        }
        let candidate = if let Some(candidate) =
            history.checkpoint.as_ref().and_then(|s| s.candidate)
        {
            repo.verify_evidence(&GitEvidence {
                sha: candidate.to_string(),
                attempt_id: implementer,
            })?;
            repo.verify_worktree(implementer, project.base.as_str(), candidate.as_str())?;
            candidate
        } else {
            let restored: [String; 2];
            let (implementation, regression) = if let Some(stage) = &history.checkpoint {
                restored = serde_json::from_slice(&read_bytes(&changes_path, 131072)?)
                    .map_err(|_| MinutesError::State)?;
                if stage.changes != change_digests(restored[0].as_bytes(), restored[1].as_bytes())?
                {
                    return Err(MinutesError::State);
                }
                (restored[0].as_str(), restored[1].as_str())
            } else {
                (IMPLEMENTATION, REGRESSION)
            };
            let hashes = [hash(seed), hash(seed_test)];
            let edits = [
                Edit {
                    path: NAMES[0],
                    before: &hashes[0],
                    text: implementation,
                },
                Edit {
                    path: NAMES[1],
                    before: &hashes[1],
                    text: regression,
                },
            ];
            let message = "Implement minute formatting and tests";
            let result = match author {
                Some(work) => repo.record_guarded(&work, message, &edits, &guard),
                None => repo.reconcile_edits(
                    implementer,
                    project.base.as_str(),
                    message,
                    &edits,
                    &guard,
                ),
            }
            .map_err(checked)?;
            if peer.is_some() {
                guard().map_err(checked)?;
            }
            let candidate = result.sha.parse::<Sha>().map_err(|_| MinutesError::State)?;
            if peer.is_some() {
                checkpoint(&mut history, &|stage| stage.candidate = Some(candidate))?;
            }
            candidate
        };
        let diff = repo
            .repository()
            .diff(project.base.as_str(), candidate.as_str())?;
        let verified_files = repo.repository().read_flat(candidate.as_str(), NAMES)?;
        let [module, tests] = verified_files.as_slice() else {
            return Err(MinutesError::State);
        };
        if let Some(stage) = &history.checkpoint
            && stage.changes != change_digests(module, tests)?
        {
            return Err(MinutesError::State);
        }
        let (evidence, qualified) = if let Some(stage) = &history.checkpoint
            && let Some(evidence) = &stage.qa
        {
            if evidence.diff != diff {
                return Err(MinutesError::Stale);
            }
            repo.verify_worktree(reviewer, candidate.as_str(), candidate.as_str())?;
            (evidence.clone(), stage.qualified)
        } else {
            if recovering {
                repo.checkout_or_verify(reviewer, candidate.as_str(), &guard)
            } else {
                repo.checkout_guarded(reviewer, candidate.as_str(), &guard)
            }
            .map_err(checked)?;
            guard().map_err(checked)?;
            let report = runtime.block_on(run_minutes(
                module,
                tests,
                remaining()?,
                cancel.child_token(),
            ));
            if cancel.is_cancelled() {
                return Err(MinutesError::Interrupted);
            }
            let red = if report.accepted {
                // A distinct read-only checkout confirms exact bytes and checks that
                // the candidate suite exposes the defect on the base.
                repo.verify_worktree(reviewer, candidate.as_str(), candidate.as_str())?;
                guard().map_err(checked)?;
                runtime
                    .block_on(run_minutes(seed, tests, remaining()?, cancel.child_token()))
                    .exit
                    == 1
            } else {
                false
            };
            if cancel.is_cancelled() {
                return Err(MinutesError::Interrupted);
            }
            let evidence = MinutesEvidence {
                candidate,
                diff,
                exit: report.exit,
                output: report.summary,
            };
            let qualified = report.accepted && red;
            if peer.is_some() {
                checkpoint(&mut history, &|s| {
                    s.qa = Some(evidence.clone());
                    s.qualified = qualified;
                })?;
            }
            (evidence, qualified)
        };
        let roles = if let Some(peer) = peer {
            let stage = history.checkpoint.as_ref().ok_or(MinutesError::State)?;
            if stage.claimed && stage.review.is_none() {
                let (_owner, review, _) = consume(&history, reviewer, "inspect", candidate)?;
                checkpoint(&mut history, &|s| s.review = Some(review.clone()))?;
                guard().map_err(checked)?;
                self.retire(reviewer, || guard().map_err(checked))?;
            } else if !stage.claimed {
                verify_candidate(
                    &repo,
                    &history,
                    &Evaluation {
                        implementer,
                        reviewer,
                        evidence: &evidence,
                        gate: None,
                        decision: None,
                    },
                )?;
                guard().map_err(checked)?;
                // Measure the suite independently of its spelling. Each reference
                // implementation gives a wrong answer at exactly one boundary.
                let mut detected = [false; 3];
                for (observed, n) in detected.iter_mut().zip([0, 65, 5999]) {
                    if cancel.is_cancelled() {
                        return Err(MinutesError::Interrupted);
                    }
                    let probe = format!(
                        "export const formatMinutes = n => n === {n} ? 'wrong' : [Math.floor(n/60),n%60].map(x=>String(x).padStart(2,'0')).join(':')\n"
                    );
                    let outcome = runtime.block_on(run_minutes(
                        probe.as_bytes(),
                        tests,
                        remaining()?,
                        cancel.child_token(),
                    ));
                    *observed = match outcome.exit {
                        1 => true,
                        0 => false,
                        _ => return Err(MinutesError::Interrupted),
                    };
                }
                let checks = forgecrade_t3::MinutesChecks {
                    changes: stage.changes,
                    detected,
                };
                repo.verify_worktree(reviewer, candidate.as_str(), candidate.as_str())?;
                if cancel.is_cancelled() {
                    return Err(MinutesError::Interrupted);
                }
                remaining()?;
                checkpoint(&mut history, &|s| s.claimed = true)?;
                let (returned, edits) = dispatch(
                    &history,
                    peer,
                    reviewer,
                    "inspect",
                    candidate,
                    2,
                    Some(checks),
                )?;
                let (_owner, review, _) = consume(&history, reviewer, "inspect", candidate)?;
                if returned != review || !edits.is_empty() {
                    return Err(MinutesError::State);
                }
                #[cfg(test)]
                if self.fail_review_save {
                    return Err(MinutesError::State);
                }
                checkpoint(&mut history, &|s| s.review = Some(review.clone()))?;
                guard().map_err(checked)?;
                self.retire(reviewer, || guard().map_err(checked))?;
            }
            let stage = history.checkpoint.as_ref().ok_or(MinutesError::State)?;
            let review = stage.review.clone().ok_or(MinutesError::Interrupted)?;
            Some(Box::new(forgecrade_t3::MinutesProof {
                author: stage.author.clone(),
                review,
            }))
        } else {
            None
        };
        let evaluation = Evaluation {
            implementer,
            reviewer,
            evidence: &evidence,
            gate: None,
            decision: None,
        };
        verify_root(&self.root)?;
        journal::still_current(&self.root, &history)?;
        verify_candidate(&repo, &history, &evaluation)?;
        guard().map_err(checked)?;
        let evaluated_at = history.checkpoint.take().map_or_else(now, |s| Ok(s.at))?;
        history.events.push(Event::Evaluated {
            at: evaluated_at,
            evidence,
            passed: qualified
                && roles
                    .as_ref()
                    .is_none_or(|r| r.review.receipt.output() == format!("APPROVE {candidate}")),
            roles,
        });
        journal::save(&self.root, &history)?;
        Ok(self.view())
    }

    /// Consume an exact-candidate decision and publish at most one private ref.
    ///
    /// # Errors
    ///
    /// Refuses a stale or changed gate, repeated incompatible decisions and interrupted checks.
    pub async fn decide(
        &self,
        gate: MinutesGate,
        choice: Choice,
        cancel: CancellationToken,
    ) -> Result<MinutesView, MinutesError> {
        let minutes = self.clone();
        let runtime = Handle::current();
        tokio::task::spawn_blocking(move || minutes.consume(gate, choice, &cancel, &runtime))
            .await
            .map_err(|_| MinutesError::Interrupted)?
    }

    fn consume(
        &self,
        gate: MinutesGate,
        choice: Choice,
        cancel: &CancellationToken,
        runtime: &Handle,
    ) -> Result<MinutesView, MinutesError> {
        verify_root(&self.root)?;
        let _owner = journal::lease(&self.root)?;
        let Some(mut history) = journal::load(&self.root)? else {
            if let Some(replayed) = crate::legacy::replay_decision(&self.root, gate, choice)? {
                return Ok(replayed);
            }
            return self
                .binding
                .as_ref()
                .ok_or(MinutesError::Stale)?
                .consume(&self.root, gate, choice, cancel, runtime);
        };
        let Phase::Evaluated(evaluation) = history.phase()? else {
            return Err(MinutesError::Stale);
        };
        if evaluation.gate != Some(gate) {
            return Err(MinutesError::Stale);
        }
        if let Some(recorded) = evaluation.decision {
            return if recorded == choice {
                Ok(self.view())
            } else {
                Err(MinutesError::Stale)
            };
        }
        if now()? >= gate.expires_at || cancel.is_cancelled() {
            return Err(MinutesError::Stale);
        }
        let repo = self.repo(&history)?;
        let paths = verify_candidate(&repo, &history, &evaluation)?;
        let delivery = if choice == Choice::Approve {
            let snapshots = CheckoutSnapshot::capture(&paths)?;
            let files = repo
                .repository()
                .read_flat(gate.candidate.as_str(), NAMES)?;
            let [module, tests] = files.as_slice() else {
                return Err(MinutesError::State);
            };
            let report = runtime.block_on(run_minutes(
                module,
                tests,
                CHECK_DEADLINE,
                cancel.child_token(),
            ));
            if cancel.is_cancelled()
                || !report.accepted
                || report.exit != evaluation.evidence.exit
                || report.summary != evaluation.evidence.output
            {
                return Err(MinutesError::Stale);
            }
            verify_root(&self.root)?;
            verify_candidate(&repo, &history, &evaluation)?;
            Some(Delivery::new(
                "main",
                history.project.base.as_str(),
                gate.candidate.as_str(),
                Attribution::Minutes {
                    run: history.project.run,
                },
                gate.expires_at,
                snapshots,
            )?)
        } else {
            None
        };
        journal::still_current(&self.root, &history)?;
        let at = now()?;
        if cancel.is_cancelled() || at >= gate.expires_at {
            return Err(MinutesError::Stale);
        }
        history.events.push(Event::Decided { at, gate, choice });
        journal::save(&self.root, &history)?;
        if let Some(delivery) = delivery {
            // A decision was consumed. Any uncertainty must be observed through
            // view(), never rerun the effect.
            let _ = repo.publish(&delivery, || {
                if cancel.is_cancelled() {
                    u64::MAX
                } else {
                    now().unwrap_or(u64::MAX)
                }
            });
        }
        Ok(self.view())
    }

    fn repo(&self, record: &Journal) -> Result<IsolatedRepository, MinutesError> {
        let repo = IsolatedRepository::open(&self.root.join("repo"))?;
        if repo.repository().identity() != record.identity {
            return Err(MinutesError::Stale);
        }
        Ok(repo)
    }
}

fn verify_root(path: &Path) -> Result<(), MinutesError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || path.canonicalize()? != path {
        return Err(MinutesError::State);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(MinutesError::State);
        }
    }
    Ok(())
}

pub(crate) fn now() -> Result<u64, MinutesError> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| MinutesError::State)?;
    u64::try_from(duration.as_millis()).map_err(|_| MinutesError::State)
}

fn change_digests(code: &[u8], tests: &[u8]) -> Result<[Digest; 2], MinutesError> {
    for data in [code, tests] {
        if data.is_empty()
            || data.len() > 6000
            || !data
                .iter()
                .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\n' | b'\t'))
        {
            return Err(MinutesError::State);
        }
    }
    Ok([
        Digest::from_bytes(Sha256::digest(code).into()),
        Digest::from_bytes(Sha256::digest(tests).into()),
    ])
}

fn hash(bytes: &[u8]) -> String {
    Digest::from_bytes(Sha256::digest(bytes).into()).to_string()
}

pub(crate) fn read_bytes(path: &Path, bound: u64) -> Result<Vec<u8>, MinutesError> {
    let input: File = journal::plain_file(path, bound)?;
    let mut buffer = Vec::new();
    input.take(bound + 1).read_to_end(&mut buffer)?;
    if buffer.len() as u64 > bound {
        return Err(MinutesError::State);
    }
    Ok(buffer)
}

fn index_bytes(path: &Path) -> Result<Vec<u8>, MinutesError> {
    read_bytes(&path.join(".git").join("index"), 16_384)
}

fn verify_draft(repo: &IsolatedRepository, record: &Journal) -> Result<(), MinutesError> {
    let git = repo.repository();
    git.revalidate()?;
    git.require_local()?;
    let path = git.path();
    if git.head("main")? != record.project.base.as_str()
        || read_bytes(&path.join(".git/HEAD"), 64)? != b"ref: refs/heads/main\n"
        || read_bytes(&path.join(NAMES[0]), 6000)? != LOCAL_DRAFT
        || read_bytes(&path.join(NAMES[1]), 6000)? != SEED_TEST
        || hash(&index_bytes(path)?) != record.index_hash
    {
        return Err(MinutesError::Stale);
    }
    let mut entries = fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort();
    if entries != [".git", NAMES[0], NAMES[1]].map(std::ffi::OsString::from) {
        return Err(MinutesError::Stale);
    }
    Ok(())
}

fn verify_candidate(
    repo: &IsolatedRepository,
    record: &Journal,
    evaluation: &Evaluation<'_>,
) -> Result<Vec<PathBuf>, MinutesError> {
    verify_draft(repo, record)?;
    let candidate = evaluation.evidence.candidate.as_str();
    let base = record.project.base.as_str();
    let git = repo.repository();
    repo.verify_evidence(&GitEvidence {
        sha: candidate.to_owned(),
        attempt_id: evaluation.implementer,
    })?;
    if git.parents(candidate)? != [base]
        || git.changed_paths(base, candidate)? != NAMES
        || git.diff(base, candidate)? != evaluation.evidence.diff
    {
        return Err(MinutesError::Stale);
    }
    if let Some(Event::Evaluated {
        roles: Some(roles), ..
    }) = record.events.get(1)
        && let Some(proof) = &roles.author.attestation
    {
        let files = git.read_flat(candidate, NAMES)?;
        let [code, tests] = files.as_slice() else {
            return Err(MinutesError::State);
        };
        if proof.changes() != change_digests(code, tests)? {
            return Err(MinutesError::Stale);
        }
    }
    let author = repo.verify_worktree(evaluation.implementer, base, candidate)?;
    let reviewer = repo.verify_worktree(evaluation.reviewer, candidate, candidate)?;
    let original = git.path();
    let mut paths = vec![
        original.to_owned(),
        original.join(".git/index"),
        original.join(".git/HEAD"),
    ];
    paths.extend(NAMES.iter().map(|name| original.join(name)));
    paths.extend(author.snapshot_paths()?);
    paths.extend(reviewer.snapshot_paths()?);
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn independent_veto_survives_reopen_and_never_grants_delivery()
    -> Result<(), Box<dyn std::error::Error>> {
        use forgecrade_t3::{DispatchVersion, MinutesProof, RoleProof, TurnIntent};
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("minutes");
        let fixture = Minutes::open(&root)?;
        let project = fixture.register()?.project.ok_or(MinutesError::State)?;
        let mut history = journal::load(&root)?.ok_or(MinutesError::State)?;
        let (implementer, reviewer) = (Uuid::new_v4(), Uuid::new_v4());
        let candidate = "a".repeat(40).parse::<Sha>()?;
        let proof = |id: Uuid,
                     role: &str,
                     sha: Sha,
                     output: String,
                     at: u64|
         -> Result<RoleProof, Box<dyn std::error::Error>> {
            Ok(RoleProof {
                attestation: None,
                intent: TurnIntent::new(
                    &format!("{id}-{role}"),
                    sha.as_str(),
                    DispatchVersion::Scoped,
                )?,
                receipt: serde_json::from_value(serde_json::json!({"output":output,"turn":{
                "projectId":"fixture","threadId":format!("thread-{id}"),"runId":id,"inputSha":sha,"worktree":format!("factory-{id}"),
                "startedAt":at,"completedAt":at+1}}))?,
            })
        };
        let roles = MinutesProof {
            author: proof(implementer, "minutes", project.base, "DONE".into(), 2)?,
            review: proof(
                reviewer,
                "inspect",
                candidate,
                format!("REJECT {candidate} TESTS"),
                4,
            )?,
        };
        history.events.push(Event::Started {
            implementer,
            reviewer,
            at: 1,
            offline: true,
        });
        let mut interrupted = history.clone();
        interrupted.checkpoint = Some(Box::new(crate::MinutesCheckpoint {
            run: project.run,
            author: roles.author.clone(),
            changes: change_digests(b"module", b"tests")?,
            candidate: Some(candidate),
            qa: Some(MinutesEvidence {
                candidate,
                diff: "fixture".into(),
                exit: 0,
                output: String::new(),
            }),
            qualified: true,
            claimed: true,
            review: Some(roles.review.clone()),
            at: 6,
        }));
        journal::save(&root, &interrupted)?;
        let veto = Minutes::open(&root)?.view();
        assert_eq!(veto.status, MinutesStatus::Failed);
        assert!(veto.gate.is_none() && !veto.offline_recovery);
        assert_eq!(veto.veto.unwrap().reason, Some(crate::VetoReason::Tests));
        assert_eq!(journal::load(&root)?, Some(interrupted));
        history.events.push(Event::Evaluated {
            roles: Some(Box::new(roles)),
            at: 6,
            evidence: MinutesEvidence {
                candidate,
                diff: "fixture".into(),
                exit: 0,
                output: String::new(),
            },
            passed: false,
        });
        journal::save(&root, &history)?;
        let view = Minutes::open(&root)?.view();
        assert_eq!(view.status, MinutesStatus::Failed);
        assert_eq!(
            view.veto,
            Some(crate::ReviewVeto {
                sha: candidate,
                reason: Some(crate::VetoReason::Tests)
            })
        );
        assert!(view.gate.is_none());
        let gate = MinutesGate {
            project,
            candidate,
            expires_at: now()? + 1000,
        };
        assert!(
            fixture
                .decide(gate, Choice::Approve, CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(journal::load(&root)?, Some(history.clone()));
        if let Event::Evaluated { passed, .. } = &mut history.events[1] {
            *passed = true;
        }
        assert!(history.phase().is_err());
        Ok(())
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires confined T3 0.1.16 and adjacent sidecar"]
    async fn checkpointed_roles_resume_without_repeating_dispatch()
    -> Result<(), Box<dyn std::error::Error>> {
        let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
        let peer = forgecrade_t3::OfflineCheck::prepare(bundle.into(), &CancellationToken::new())
            .await
            .map_err(|_| "prepare")?;
        tokio::task::spawn_blocking(move || -> Result<(), MinutesError> {
            let temp = tempfile::tempdir()?;
            let root = temp.path().join("minutes");
            let project = Minutes::open(&root)?.register()?.project.unwrap();
            let rt = Handle::current();
            let blocked = root.join("author-changes-v1.json");
            fs::create_dir(&blocked)?;
            let initial = Minutes::open(&root)?.execute(
                project,
                &CancellationToken::new(),
                &rt,
                Some(&peer),
                || {},
            );
            assert!(matches!(initial, Err(MinutesError::State)), "{initial:?}");
            fs::remove_dir(blocked)?;
            let service = Minutes::open(&root)?;
            let log = journal::load(&root)?.unwrap();
            let Event::Started {
                implementer,
                reviewer,
                ..
            } = log.events[0]
            else {
                unreachable!()
            };
            service.read_answer(implementer, "minutes", project.base)?;
            assert!(log.checkpoint.is_none() && service.view().offline_recovery);
            let assert_blocked = |id| -> Result<(), MinutesError> {
                let pending = service.pending_root(id)?;
                let log = journal::load(&root)?;
                let lock = File::options()
                    .read(true)
                    .write(true)
                    .open(pending.join("t3-runtime/forgecrade.lock"))?;
                let path = pending.join("t3-receipts/epoch-v1");
                let stopped = fs::read(&path)?;
                let mut live: serde_json::Value = serde_json::from_slice(&stopped).unwrap();
                live["stopped"] = false.into();
                // Model the durable state left by an exited coordinator with
                // its lock released, independently of a live or poisoned lock.
                for (held, quarantined) in [(true, false), (false, true), (false, false)] {
                    if quarantined {
                        lock.set_len(1)?;
                    } else if held {
                        lock.try_lock().unwrap();
                    } else {
                        fs::write(&path, serde_json::to_vec(&live).unwrap())?;
                    }
                    let _blocked = service.execute(
                        project,
                        &CancellationToken::new(),
                        &rt,
                        Some(&peer),
                        || {},
                    );
                    assert_eq!(journal::load(&root)?, log);
                    assert!(pending.is_dir() && service.view().gate.is_none());
                    if id == implementer {
                        assert!(!root.join(id.to_string()).exists());
                    }
                    if quarantined {
                        lock.set_len(0)?;
                    } else if held {
                        lock.unlock()?;
                    } else {
                        assert_eq!(fs::read(&path)?, serde_json::to_vec(&live).unwrap());
                        fs::write(&path, &stopped)?;
                    }
                }
                Ok(())
            };
            let lose_attestation = |id, role: &str, sha| -> Result<(), MinutesError> {
                let pending = service.pending_root(id)?;
                let saved = service.read_answer(id, role, sha)?.0;
                let path = pending
                    .join("t3-receipts")
                    .join(format!("{id}-{role}.attestation"));
                fs::remove_file(&path)?;
                let (recovered, _, missing) = service.read_answer(id, role, sha)?;
                assert!(missing && !path.exists() && service.view().offline_recovery);
                assert_eq!(saved, recovered);
                Ok(())
            };
            lose_attestation(implementer, "minutes", project.base)?;
            assert_blocked(implementer)?;
            let mut original = Some(service.read_answer(implementer, "minutes", project.base)?.0);
            for step in 0..10 {
                if step == 9 {
                    let mut service = Minutes::open(&root)?;
                    service.fail_review_save = true;
                    assert!(matches!(
                        service.execute(
                            project,
                            &CancellationToken::new(),
                            &rt,
                            Some(&peer),
                            || {}
                        ),
                        Err(MinutesError::State)
                    ));
                    assert!(service.view().offline_recovery && service.view().gate.is_none());
                    let pending = journal::load(&root)?.unwrap().checkpoint.unwrap();
                    assert!(pending.claimed && pending.review.is_none());
                    service.read_answer(reviewer, "inspect", pending.candidate.unwrap())?;
                    lose_attestation(reviewer, "inspect", pending.candidate.unwrap())?;
                    assert_blocked(reviewer)?;
                }
                let qa_calls = std::cell::Cell::new(0);
                let cancel = CancellationToken::new();
                let result =
                    Minutes::open(&root)?.execute(project, &cancel, &rt, Some(&peer), || {
                        if let Some(record) = journal::load(&root).unwrap()
                            && let Some(s) = record.checkpoint
                            && let Event::Started {
                                implementer,
                                reviewer,
                                ..
                            } = &record.events[0]
                            && match step {
                                0 => s.candidate.is_none(),
                                1 => root.join(implementer.to_string()).is_dir(),
                                2 => fs::read(root.join(implementer.to_string()).join(NAMES[0]))
                                    .is_ok_and(|bytes| bytes != SEED),
                                3 => fs::read(root.join(implementer.to_string()).join(NAMES[1]))
                                    .is_ok_and(|bytes| bytes != SEED_TEST),
                                4 => root
                                    .join("repo/.git/refs/forgecrade/attempts")
                                    .join(implementer.to_string())
                                    .is_file(),
                                5 => s.candidate.is_some(),
                                6 => root.join(reviewer.to_string()).is_dir(),
                                7 => {
                                    qa_calls.set(qa_calls.get() + 1);
                                    qa_calls.get() == 2
                                }
                                8 => s.qa.is_some() && !s.claimed,
                                _ => s.review.is_some(),
                            }
                        {
                            cancel.cancel();
                        }
                    });
                assert!(matches!(result, Err(MinutesError::Interrupted)));
                let record = journal::load(&root)?.unwrap();
                if step == 0 || step == 9 {
                    let id = if step == 0 { implementer } else { reviewer };
                    assert_blocked(id)?;
                    let retired = root.join(format!("retired-{id}"));
                    let cut = CancellationToken::new();
                    let result =
                        Minutes::open(&root)?.execute(project, &cut, &rt, Some(&peer), || {
                            if retired.is_dir() {
                                cut.cancel();
                            }
                        });
                    assert!(matches!(result, Err(MinutesError::Interrupted)));
                    assert_eq!(record, journal::load(&root)?.unwrap());
                    let original = fs::read_dir(&retired)?.next().unwrap()?.path();
                    fs::remove_dir_all(original.join("t3-receipts"))?;
                    assert!(!root.join(format!("pending-{id}")).exists());
                }
                if matches!(step, 0 | 2 | 6) {
                    let mut expired = Minutes::open(&root)?;
                    expired.clock = Some(u64::MAX);
                    let checkout = root.join(implementer.to_string());
                    let before = NAMES
                        .iter()
                        .map(|n| fs::read(checkout.join(n)).ok())
                        .collect::<Vec<_>>();
                    assert!(matches!(
                        expired.execute(
                            project,
                            &CancellationToken::new(),
                            &rt,
                            Some(&peer),
                            || {}
                        ),
                        Err(MinutesError::Interrupted)
                    ));
                    assert!(!expired.view().offline_recovery && expired.view().gate.is_none());
                    assert_eq!(record, journal::load(&root)?.unwrap());
                    assert_eq!(checkout.exists(), step != 0);
                    assert_eq!(
                        before,
                        NAMES
                            .iter()
                            .map(|n| fs::read(checkout.join(n)).ok())
                            .collect::<Vec<_>>()
                    );
                }
                let stage = record.checkpoint.unwrap();
                assert_eq!(
                    stage.author,
                    *original.get_or_insert_with(|| stage.author.clone())
                );
                assert_eq!(stage.review.is_some(), step == 9);
                assert_eq!(stage.candidate.is_some(), step >= 5);
                assert_eq!(stage.qa.is_some(), step >= 8);
                let view = Minutes::open(&root)?.view();
                assert!(view.offline_recovery && view.gate.is_none());
            }
            let view = Minutes::open(&root)?.execute(
                project,
                &CancellationToken::new(),
                &rt,
                Some(&peer),
                || {},
            )?;
            assert_eq!(view.status, MinutesStatus::Review);
            assert!(!root.join(format!("pending-{implementer}")).exists());
            assert!(!root.join(format!("pending-{reviewer}")).exists());
            assert!(!root.join(format!("retired-{implementer}")).exists());
            assert!(!root.join(format!("retired-{reviewer}")).exists());
            assert_eq!(view, Minutes::open(&root)?.view());

            // Fail the actual attestation write on both turns. A receipt alone
            // cannot advance the journal until its snapshot is confirmed.
            let root = temp.path().join("attestation");
            let mut service = Minutes::open(&root)?;
            let project = service.register()?.project.unwrap();
            service.fail_attestation = Some("attestation");
            let mut turns = Vec::new();
            for role in ["minutes", "inspect"] {
                assert!(matches!(
                    service.execute(project, &CancellationToken::new(), &rt, Some(&peer), || {}),
                    Err(MinutesError::Interrupted)
                ));
                let log = journal::load(&root)?.unwrap();
                let Event::Started {
                    implementer,
                    reviewer,
                    ..
                } = log.events[0]
                else {
                    unreachable!()
                };
                let (id, sha) = if role == "minutes" {
                    (implementer, project.base)
                } else {
                    (reviewer, log.checkpoint.unwrap().candidate.unwrap())
                };
                let path = service
                    .pending_root(id)?
                    .join("t3-receipts")
                    .join(format!("{id}-{role}.attestation"));
                assert!(
                    path.is_dir()
                        && path.with_extension("receipt").is_file()
                        && service.view().gate.is_none()
                );
                fs::remove_dir(&path)?;
                // Simulate exit after the atomic result, before receipt publication.
                fs::remove_file(path.with_extension("receipt"))?;
                let (proof, _, missing) = service.read_answer(id, role, sha)?;
                assert!(missing && service.view().offline_recovery);
                turns.push(proof);
            }
            let resumed = Minutes::open(&root)?.execute(
                project,
                &CancellationToken::new(),
                &rt,
                Some(&peer),
                || {},
            )?;
            assert_eq!(resumed.status, MinutesStatus::Review);
            let log = journal::load(&root)?.unwrap();
            let Event::Evaluated {
                roles: Some(roles), ..
            } = &log.events[1]
            else {
                unreachable!()
            };
            assert_eq!([&roles.author, &roles.review], [&turns[0], &turns[1]]);
            {
                let suffix = "answer";
                let root = temp.path().join(suffix);
                let mut service = Minutes::open(&root)?;
                let project = service.register()?.project.unwrap();
                service.fail_attestation = Some(suffix);
                let mut original = Vec::new();
                for role in ["minutes", "inspect"] {
                    assert!(matches!(
                        service.execute(
                            project,
                            &CancellationToken::new(),
                            &rt,
                            Some(&peer),
                            || {}
                        ),
                        Err(MinutesError::Interrupted)
                    ));
                    let log = journal::load(&root)?.unwrap();
                    let Event::Started {
                        implementer,
                        reviewer,
                        ..
                    } = log.events[0]
                    else {
                        unreachable!()
                    };
                    let id = if role == "minutes" {
                        implementer
                    } else {
                        reviewer
                    };
                    let file = service
                        .pending_root(id)?
                        .join("t3-receipts")
                        .join(format!("{id}-{role}.{suffix}"));
                    assert!(
                        file.is_dir()
                            && !file.with_extension("receipt").is_file()
                            && service.view().gate.is_none()
                    );
                    assert!(!file.with_extension("answer").is_file());
                    original.push(fs::read(file.with_extension("result-digest"))?);
                    fs::remove_dir(&file)?;
                    let digest = file.with_extension("result-digest");
                    let state = service.pending_root(id)?;
                    let directory = file.parent().unwrap();
                    let epoch = fs::read(directory.join("epoch-v1"))?;
                    let dispatch = fs::read(file.with_extension("intent"))?;
                    // Without the original digest even a completed snapshot cannot
                    // establish the first binding between the request and its edits.
                    fs::remove_file(&digest)?;
                    assert!(!Minutes::open(&root)?.view().offline_recovery);
                    assert!(forgecrade_t3::RoleProof::unrecorded_minutes(&state, id).is_err());
                    assert!(!digest.exists() && !file.exists());
                    fs::write(&digest, original.last().unwrap())?;
                    assert!(Minutes::open(&root)?.view().offline_recovery);

                    let contract = forgecrade_t3::RoleProof::unrecorded_minutes(&state, id).unwrap();
                    let cancelled = CancellationToken::new();
                    cancelled.cancel();
                    assert!(rt.block_on(peer.restore_minutes(&state, contract.clone(), &cancelled)).is_err());
                    assert!(!directory.join("observer-v1").exists());

                    // Cancel a live observer as soon as its runtime owns the lock.
                    let cancel = CancellationToken::new();
                    let result = rt.block_on(async {
                        let cancel_observer = async {
                            let file = File::options().read(true).write(true)
                                .open(state.join("t3-runtime/forgecrade.lock")).unwrap();
                            loop {
                                if directory.join("observer-v1").is_file() {
                                    if file.try_lock().is_err() {
                                        cancel.cancel();
                                        break;
                                    }
                                    file.unlock().unwrap();
                                }
                                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                            }
                        };
                        tokio::select! {
                            result = peer.restore_minutes(&state, contract, &cancel) => result,
                            () = async {cancel_observer.await; std::future::pending::<()>().await;} => unreachable!(),
                        }
                    });
                    assert!(result.is_err() && cancel.is_cancelled());
                    assert_eq!(epoch, fs::read(directory.join("epoch-v1"))?);
                    assert_eq!(dispatch, fs::read(file.with_extension("intent"))?);
                    assert!(!file.with_extension("cancelled").exists());
                    assert!(Minutes::open(&root)?.view().offline_recovery);
                }
                let view = Minutes::open(&root)?.execute(
                    project,
                    &CancellationToken::new(),
                    &rt,
                    Some(&peer),
                    || {},
                )?;
                assert_eq!(view.status, MinutesStatus::Review);
                let log = journal::load(&root)?.unwrap();
                let Event::Evaluated {
                    roles: Some(roles), ..
                } = &log.events[1]
                else {
                    unreachable!()
                };
                for (proof, bytes) in [&roles.author, &roles.review].into_iter().zip(original) {
                    let digest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(digest["sha256"], hash(&serde_json::to_vec(proof).unwrap()));
                }
            }
            Ok(())
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_after_started_fences_each_git_boundary() -> Result<(), MinutesError> {
        for stop in [1, 2, 3, 6, 12, 13] {
            let temp = tempfile::tempdir()?;
            let root = temp.path().join("minutes");
            let fixture = Minutes::open(&root)?;
            let project = fixture.register()?.project.ok_or(MinutesError::State)?;
            let rt = Handle::current();
            let result = tokio::task::spawn_blocking(move || {
                let cancel = CancellationToken::new();
                let count = std::cell::Cell::new(0);
                let result = fixture.execute(project, &cancel, &rt, None, || {
                    count.set(count.get() + 1);
                    if count.get() == stop {
                        cancel.cancel();
                    }
                });
                assert_eq!(count.get(), stop);
                result
            })
            .await
            .unwrap();
            assert!(matches!(result, Err(MinutesError::Interrupted)));
            let history = journal::load(&root)?.ok_or(MinutesError::State)?;
            assert!(matches!(history.phase()?, Phase::Started));
            assert_eq!(Minutes::open(&root)?.view().status, MinutesStatus::Paused);
            assert_eq!(journal::load(&root)?, Some(history));
        }
        Ok(())
    }

    #[tokio::test]
    async fn process_loss_leaves_started_intent_on_hold() -> Result<(), MinutesError> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("minutes");
        let fixture = Minutes::open(&root)?;
        let project = fixture.register()?.project.ok_or(MinutesError::State)?;
        let mut history = journal::load(&root)?.ok_or(MinutesError::State)?;
        history.events.push(Event::Started {
            offline: false,
            at: now()?,
            implementer: Uuid::new_v4(),
            reviewer: Uuid::new_v4(),
        });
        journal::save(&root, &history)?;
        let reopened = Minutes::open(&root)?;
        assert_eq!(reopened.view().status, MinutesStatus::Paused);
        assert_eq!(
            reopened
                .start(project, CancellationToken::new())
                .await?
                .status,
            MinutesStatus::Paused
        );
        assert_eq!(journal::load(&root)?, Some(history));
        assert_eq!(std::fs::read_dir(&root)?.count(), 3);
        Ok(())
    }
}
