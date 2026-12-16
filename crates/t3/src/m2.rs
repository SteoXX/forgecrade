//! Portable adapter for the single, fixed M2 evidence task.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    DispatchLease, ProviderCommand, ProviderError, QUALIFIED_T3_VERSION, T3Transport,
    ThreadCommand, WorktreeProof,
    journal::{Journal, check_directory},
    types::sha_valid,
    wire::{NullableId, ThreadStatus, declares_flags, decode},
};

pub(crate) const BRANCH: &str = "factory/m2/task";
pub(crate) const MODEL: &str = "gpt-5.2";
#[cfg(target_os = "linux")]
pub(crate) const MESSAGE: &str = "Write the synthetic M2 evidence file.";
pub(crate) const EVIDENCE: &[u8] = "forgecrade · synthetic M2 fixture\n".as_bytes();

/// Immutable authorization for the legacy M2 task. Each dedicated runtime
/// supports one SHA and never relaunches an already recorded task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct M2Input(String);

impl M2Input {
    /// Validates the exact Git SHA-1 in the authorization.
    ///
    /// # Errors
    ///
    /// Returns [ProviderError::Scope] for a non-hexadecimal or abbreviated SHA.
    pub fn new(sha: &str) -> Result<Self, ProviderError> {
        if sha_valid(sha) {
            Ok(Self(sha.to_owned()))
        } else {
            Err(ProviderError::Scope)
        }
    }

    /// The authorized Git revision.
    pub fn sha(&self) -> &str {
        &self.0
    }

    pub(crate) fn title(&self) -> String {
        format!("forgecrade M2 {}", self.0)
    }
}

impl TryFrom<String> for M2Input {
    type Error = ProviderError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl From<M2Input> for String {
    fn from(value: M2Input) -> Self {
        value.0
    }
}

/// The legacy persisted M2 binding JSON shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct M2Binding {
    runtime_project: String,
    thread_id: String,
    runtime_run_id: String,
    worktree: String,
}

impl M2Binding {
    /// Project ID returned by the real T3 namespace.
    pub fn runtime_project(&self) -> &str {
        &self.runtime_project
    }
    /// Exact T3 thread ID.
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }
    /// Exact T3 run ID.
    pub fn runtime_run_id(&self) -> &str {
        &self.runtime_run_id
    }
    /// Worktree basename, relative to the engine's verified directory.
    pub fn worktree(&self) -> &str {
        &self.worktree
    }
}

/// Observation of the fixed evidence task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum M2Snapshot {
    /// Runtime completed and the adapter verified the checkout and artifact.
    Completed(M2Binding),
    /// Runtime confirmed failure or cancellation of the bound task.
    Failed,
    /// Runtime has no unique, verifiable terminal result yet.
    Unknown,
}

/// The M2 provider adapter, distinct from the Invoice turn profile.
pub struct M2Adapter<T> {
    transport: T,
    journal: Journal,
    worktrees: PathBuf,
    verify: Arc<super::Verifier>,
    probe: tokio::sync::OnceCell<()>,
}

impl<T: T3Transport> M2Adapter<T> {
    /// Opens the scoped adapter. The caller verifies Git repository identity,
    /// branch and HEAD against each independently correlated checkout.
    ///
    /// # Errors
    ///
    /// Invalid or ambiguous state paths fail closed.
    pub fn new(
        transport: T,
        state: &Path,
        worktrees: PathBuf,
        verify: impl Fn(&WorktreeProof<'_>) -> Result<(), ProviderError> + Send + Sync + 'static,
    ) -> Result<Self, ProviderError> {
        check_directory(state)?;
        check_directory(&worktrees)?;
        if state.parent().is_none() || worktrees == state || !worktrees.starts_with(state) {
            return Err(ProviderError::Scope);
        }
        Ok(Self::prepared(
            transport,
            Journal::open(state)?,
            worktrees,
            verify,
        ))
    }

    pub(crate) fn prepared(
        transport: T,
        journal: Journal,
        worktrees: PathBuf,
        verify: impl Fn(&WorktreeProof<'_>) -> Result<(), ProviderError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            transport,
            journal,
            worktrees,
            verify: Arc::new(verify),
            probe: tokio::sync::OnceCell::new(),
        }
    }

    /// Returns the transport so its caller can confirm service shutdown.
    pub fn into_transport(self) -> T {
        self.transport
    }

    /// Dispatches the fixed synthetic task once and then observes it.
    ///
    /// A transport error after the durable intent is written never grants a
    /// second start. The next invocation with the same SHA observes the
    /// original task. A different SHA is incompatible with this runtime.
    ///
    /// # Errors
    ///
    /// An expired authorization, conflict or unavailable runtime fails closed.
    pub async fn submit(
        &self,
        input: &M2Input,
        lease: &mut (dyn FnMut() -> Result<DispatchLease, ProviderError> + Send),
        cancel: &CancellationToken,
    ) -> Result<M2Snapshot, ProviderError> {
        self.probe(cancel).await?;
        if self.has_intent(input).await? {
            return self.inspect(input, cancel).await;
        }
        let listed = self.list(cancel).await?;
        if !listed.is_empty() {
            return Ok(M2Snapshot::Unknown);
        }
        let before = lease()?;
        before.check()?;
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let journal = self.journal.clone();
        let scoped = input.clone();
        let claimed = tokio::task::spawn_blocking(move || journal.claim_m2(&scoped))
            .await
            .map_err(|_| ProviderError::Storage)??;
        if claimed {
            let after = lease()?;
            after.check()?;
            if before.token() != after.token() {
                return Err(ProviderError::Conflict);
            }
            let _ = self
                .call(
                    ProviderCommand::StartM2 {
                        input,
                        lease: after,
                    },
                    cancel,
                )
                .await;
        }
        self.inspect(input, cancel).await
    }

    /// Reconciles the documented public list/show responses against exact M2
    /// identities and Git evidence. It never writes to the T3 state or starts a turn.
    ///
    /// # Errors
    ///
    /// Runtime discovery, transport, journal and protocol errors expose no provider data.
    pub async fn inspect(
        &self,
        input: &M2Input,
        cancel: &CancellationToken,
    ) -> Result<M2Snapshot, ProviderError> {
        self.probe(cancel).await?;
        if !self.has_intent(input).await? {
            return Ok(M2Snapshot::Unknown);
        }
        let rows = self.list(cancel).await?;
        let [row] = rows.as_slice() else {
            return Ok(M2Snapshot::Unknown);
        };
        if !row.valid() || row.title != input.title() {
            return Ok(M2Snapshot::Unknown);
        }
        let detail: M2Detail = decode(
            &self
                .call(ProviderCommand::Show(&row.thread_id), cancel)
                .await?,
        )?;
        let thread = detail.thread;
        if thread.row != *row
            || thread.branch.as_deref() != Some(BRANCH)
            || thread.model != MODEL
            || thread.provider_instance_id != "codex"
            || thread.run_count != 1
            || thread.pending_request_count != 0
            || (thread.status != ThreadStatus::Failed && !detail.error.is_null())
        {
            return Ok(M2Snapshot::Unknown);
        }
        let Some(path) = thread.worktree_path else {
            return Ok(M2Snapshot::Unknown);
        };
        let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
            return Ok(M2Snapshot::Unknown);
        };
        if !valid_worktree(name) || path.as_os_str() != self.worktrees.join(name).as_os_str() {
            return Ok(M2Snapshot::Unknown);
        }
        let worktree = name.to_owned();
        let finished = thread.status == ThreadStatus::Completed;
        if !finished
            && !matches!(
                thread.status,
                ThreadStatus::Failed | ThreadStatus::Cancelled
            )
        {
            return Ok(M2Snapshot::Unknown);
        }
        let verify = Arc::clone(&self.verify);
        let sha = input.sha().to_owned();
        let valid = tokio::task::spawn_blocking(move || {
            check_directory(&path)?;
            verify(&WorktreeProof {
                path: &path,
                branch: BRANCH,
                sha: &sha,
            })?;
            if finished {
                exact_artifact(&path)?;
            }
            Ok::<_, ProviderError>(())
        })
        .await
        .map_err(|_| ProviderError::Storage)?;
        if valid.is_err() {
            return Ok(M2Snapshot::Unknown);
        }
        if finished {
            Ok(M2Snapshot::Completed(M2Binding {
                runtime_project: thread.row.project_id,
                thread_id: thread.row.thread_id,
                runtime_run_id: thread
                    .row
                    .latest_run_id
                    .get()
                    .ok_or(ProviderError::Protocol)?
                    .to_owned(),
                worktree,
            }))
        } else {
            Ok(M2Snapshot::Failed)
        }
    }

    async fn has_intent(&self, input: &M2Input) -> Result<bool, ProviderError> {
        let journal = self.journal.clone();
        let scoped = input.clone();
        tokio::task::spawn_blocking(move || journal.m2_intent(&scoped))
            .await
            .map_err(|_| ProviderError::Storage)?
    }

    async fn list(&self, cancel: &CancellationToken) -> Result<Vec<M2Row>, ProviderError> {
        decode(&self.call(ProviderCommand::List, cancel).await?)
    }

    async fn probe(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        self.probe
            .get_or_try_init(|| async {
                let version = self.call(ProviderCommand::Version, cancel).await?;
                if std::str::from_utf8(&version)
                    .map_err(|_| ProviderError::Protocol)?
                    .trim()
                    != QUALIFIED_T3_VERSION
                {
                    return Err(ProviderError::Unavailable);
                }
                for (action, flags) in [
                    (ThreadCommand::List, &["base-dir", "json", "project"][..]),
                    (ThreadCommand::Show, &["base-dir", "json"][..]),
                    (
                        ThreadCommand::Start,
                        &[
                            "base-dir", "json", "worktree", "branch", "title", "provider", "model",
                        ][..],
                    ),
                ] {
                    declares_flags(
                        &self.call(ProviderCommand::Help(action), cancel).await?,
                        flags,
                    )?;
                }
                Ok(())
            })
            .await
            .copied()
    }

    async fn call(
        &self,
        command: ProviderCommand<'_>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, ProviderError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(ProviderError::Cancelled),
            result = tokio::time::timeout(Duration::from_secs(15), self.transport.execute(command, cancel)) => {
                result.map_err(|_| ProviderError::Expired)?
            }
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct M2Row {
    title: String,
    project_id: String,
    thread_id: String,
    latest_run_id: NullableId,
}

impl M2Row {
    fn valid(&self) -> bool {
        ascii_id(&self.project_id, b":_-")
            && self.latest_run_id.get().is_some_and(legacy_run_id)
            && thread_id(&self.thread_id)
    }
}

#[derive(Debug, Deserialize)]
struct M2Detail {
    thread: M2Thread,
    error: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct M2Thread {
    #[serde(flatten)]
    row: M2Row,
    branch: Option<String>,
    worktree_path: Option<PathBuf>,
    status: ThreadStatus,
    model: String,
    provider_instance_id: String,
    run_count: u32,
    pending_request_count: u32,
}

pub(crate) fn valid_worktree(name: &str) -> bool {
    name.strip_prefix("factory-m2-task-").is_some_and(|suffix| {
        (1..=64).contains(&suffix.len())
            && suffix
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn ascii_id(id: &str, extra: &[u8]) -> bool {
    (1..=128).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
}

pub(crate) fn thread_id(value: &str) -> bool {
    let Some(id) = value.strip_prefix("mcp:") else {
        return false;
    };
    id.len() == 36
        && uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.hyphenated().to_string() == id)
}

fn legacy_run_id(id: &str) -> bool {
    if !ascii_id(id, b"._-%:") {
        return false;
    }
    let mut bytes = id.bytes();
    while let Some(c) = bytes.next() {
        if c == b'%'
            && !(bytes.next().is_some_and(|c| c.is_ascii_hexdigit())
                && bytes.next().is_some_and(|c| c.is_ascii_hexdigit()))
        {
            return false;
        }
    }
    true
}

fn exact_artifact(worktree: &Path) -> Result<(), ProviderError> {
    let path = worktree.join("evidence.txt");
    let metadata = fs::symlink_metadata(&path).map_err(|_| ProviderError::Conflict)?;
    if !metadata.is_file() || metadata.len() != EVIDENCE.len() as u64 {
        return Err(ProviderError::Conflict);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(ProviderError::Conflict);
        }
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take((EVIDENCE.len() + 1) as u64)
                .read_to_end(&mut bytes)
        })
        .map_err(|_| ProviderError::Conflict)?;
    if bytes != EVIDENCE {
        return Err(ProviderError::Conflict);
    }
    Ok(())
}
