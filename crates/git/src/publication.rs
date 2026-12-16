use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::GitError;
use crate::command::{RefTransaction, run};
use crate::fixture::IsolatedRepository;
use crate::identity::{canonical_dir, regular, reject_link};
use crate::repository::{Repository, valid_branch, validate_sha};

/// Approved publication destination and reflog attribution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Attribution {
    /// Text workflow delivery.
    Text {
        /// Approved run.
        run: Uuid,
        /// Approval identifier.
        gate: Uuid,
    },
    /// The Invoice fixture.
    Invoice {
        /// Approval identifier.
        gate: Uuid,
    },
    /// The Minutes fixture.
    Minutes {
        /// Approved run.
        run: Uuid,
    },
}

impl Attribution {
    fn reference(self) -> String {
        match self {
            Self::Text { run, .. } => format!("refs/forgecrade/private/work/{run}"),
            Self::Invoice { .. } => "refs/forgecrade/private/invoice".into(),
            Self::Minutes { .. } => "refs/forgecrade/private/minutes".into(),
        }
    }

    fn message(self) -> String {
        match self {
            Self::Text { gate, .. } | Self::Invoice { gate } => format!("forgecrade-{gate}"),
            Self::Minutes { run } => format!("Minutes {run}"),
        }
    }
}

/// Filesystem identity and change time captured when granting an approval.
#[derive(Clone, Debug)]
pub struct CheckoutSnapshot {
    entries: Vec<(PathBuf, Stamp)>,
}

impl CheckoutSnapshot {
    /// Capture the exact checkout paths and index files bound to an approval.
    ///
    /// Paths must be canonical, ordinary files or directories. Platforms without an
    /// equivalent change-time guarantee refuse publication before accessing Git.
    pub fn capture(paths: &[PathBuf]) -> Result<Self, GitError> {
        Self::capture_bounded(paths, 256)
    }

    /// Captures the exact file identities for all frozen Catalog worktrees.
    pub fn capture_catalog(paths: &[PathBuf]) -> Result<Self, GitError> {
        Self::capture_bounded(paths, 9 * 1_040)
    }

    fn capture_bounded(paths: &[PathBuf], limit: usize) -> Result<Self, GitError> {
        if paths.is_empty() || paths.len() > limit {
            return Err(GitError::InvalidInput);
        }
        let entries = paths
            .iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|path| stamp(path).map(|metadata| (path.clone(), metadata)))
            .collect::<Result<_, _>>()?;
        Ok(Self { entries })
    }

    /// Refuse any changes after the observation was captured.
    pub fn unchanged(&self) -> Result<(), GitError> {
        for (path, expected) in &self.entries {
            if &stamp(path)? != expected {
                return Err(GitError::StaleApproval);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Stamp {
    dev: u64,
    inode: u64,
    ctime: i64,
    nanos: i64,
}

fn stamp(path: &Path) -> Result<Stamp, GitError> {
    let parent = path.parent().ok_or(GitError::InvalidInput)?;
    canonical_dir(parent)?;
    let metadata = fs::symlink_metadata(path)?;
    reject_link(&metadata)?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(GitError::Unverified);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.is_file() && metadata.nlink() != 1 {
            return Err(GitError::Unverified);
        }
        Ok(Stamp {
            dev: metadata.dev(),
            inode: metadata.ino(),
            ctime: metadata.ctime(),
            nanos: metadata.ctime_nsec(),
        })
    }
    #[cfg(not(unix))]
    Err(GitError::Unsupported)
}

/// Exact Git effect previously approved by the operator.
///
/// Callers must store and consume the approval in their journal before requesting publication.
pub struct Delivery {
    base_branch: String,
    base: String,
    candidate: String,
    attribution: Attribution,
    expires_at: u64,
    snapshot: CheckoutSnapshot,
}

impl Delivery {
    /// Build the Git request for a journaled approval.
    pub fn new(
        branch: &str,
        base: &str,
        candidate: &str,
        attribution: Attribution,
        expires_at: u64,
        snapshot: CheckoutSnapshot,
    ) -> Result<Self, GitError> {
        if !valid_branch(branch) || expires_at == 0 || base == candidate {
            return Err(GitError::InvalidInput);
        }
        validate_sha(base)?;
        validate_sha(candidate)?;
        Ok(Self {
            base_branch: branch.to_owned(),
            base: base.to_owned(),
            candidate: candidate.to_owned(),
            attribution,
            expires_at,
            snapshot,
        })
    }

    /// The fully qualified private delivery ref.
    pub fn reference(&self) -> String {
        self.attribution.reference()
    }

    /// Commit approved for delivery.
    pub fn candidate(&self) -> &str {
        &self.candidate
    }
}

impl IsolatedRepository {
    /// Publish once to the private ref of this isolated run.
    pub fn publish(&self, delivery: &Delivery, now: impl Fn() -> u64) -> Result<(), GitError> {
        let _owner = self.lock()?;
        self.repository.require_local()?;
        delivery.snapshot.unchanged()?;
        self.verify_target(delivery)?;
        publish_ref(&self.repository, delivery, &now, None)?;
        self.repository
            .confirm_delivery(delivery)
            .map_err(|_| GitError::Uncertain)
    }

    /// Import the authenticated candidate from a flat isolated workflow and publish once.
    ///
    /// The destination must have no remotes and must still point at the approved base. Only
    /// objects and a private ref may be written. The destination checkout and index are not
    /// read for content or modified. The caller must validate the fixture profile first.
    pub fn publish_flat(
        &self,
        destination: &Repository,
        delivery: &Delivery,
        names: &[&str],
        now: impl Fn() -> u64,
    ) -> Result<(), GitError> {
        self.publish_text_graph(destination, delivery, now, |repo, sha| {
            repo.read_flat(sha, names).map(|_| ())
        })
    }

    /// Imports an authenticated Catalog candidate and publishes only the approved private ref.
    ///
    /// The frozen catalog base and library must be complete before and after transfer.
    pub fn publish_catalog(
        &self,
        destination: &Repository,
        delivery: &Delivery,
        now: impl Fn() -> u64,
    ) -> Result<(), GitError> {
        if delivery.base != crate::catalog::CATALOG_BASE || delivery.base_branch != "main" {
            return Err(GitError::InvalidInput);
        }
        self.publish_text_graph(destination, delivery, now, Repository::verify_catalog)
    }

    fn publish_text_graph(
        &self,
        destination: &Repository,
        delivery: &Delivery,
        now: impl Fn() -> u64,
        authenticate: impl Fn(&Repository, &str) -> Result<(), GitError>,
    ) -> Result<(), GitError> {
        if !matches!(delivery.attribution, Attribution::Text { .. }) {
            return Err(GitError::InvalidInput);
        }
        let _owner = self.lock()?;
        self.verify_target(delivery)?;
        ensure_safe_object_import(destination)?;
        destination.require_local()?;
        if destination.head(&delivery.base_branch)? != delivery.base || now() >= delivery.expires_at
        {
            return Err(GitError::StaleApproval);
        }
        delivery.snapshot.unchanged()?;
        authenticate(&self.repository, &delivery.candidate)?;
        authenticate(destination, &delivery.base)?;
        let pack = self.run(
            ["pack-objects", "--stdout", "--revs", "--threads=1"],
            format!("{}\n^{}\n", delivery.candidate, delivery.base).as_bytes(),
        )?;
        delivery.snapshot.unchanged()?;
        ensure_safe_object_import(destination)?;
        if now() >= delivery.expires_at {
            return Err(GitError::StaleApproval);
        }
        run(&mut destination.command(), ["unpack-objects", "-q"], &pack)?;
        authenticate(destination, &delivery.candidate)?;
        publish_ref(destination, delivery, &now, None)?;
        destination
            .confirm_observed(delivery.attribution, &delivery.candidate, || {
                authenticate(destination, &delivery.candidate)
            })
            .map_err(|_| GitError::Uncertain)
    }

    fn verify_target(&self, delivery: &Delivery) -> Result<(), GitError> {
        self.verify_tree(&delivery.candidate)?;
        if !has_ancestor(&self.repository, &delivery.candidate, &delivery.base)? {
            return Err(GitError::StaleApproval);
        }
        Ok(())
    }
}

impl Repository {
    /// Observe the exact direct reference, reflog entry and authenticated candidate.
    ///
    /// This method has no Git side effects and can be used after an uncertain publish result.
    pub fn confirm_delivery(&self, delivery: &Delivery) -> Result<(), GitError> {
        self.confirm_observed(delivery.attribution, &delivery.candidate, || {
            crate::fixture::verify_tree(self, &delivery.candidate)?;
            if !has_ancestor(self, &delivery.candidate, &delivery.base)? {
                return Err(GitError::Unverified);
            }
            Ok(())
        })
    }

    /// Reconcile an existing Text delivery by its exact ref, attribution and candidate contents.
    pub fn confirm_text(
        &self,
        run: Uuid,
        gate: Uuid,
        candidate: &str,
        names: &[&str],
    ) -> Result<(), GitError> {
        self.confirm_observed(Attribution::Text { run, gate }, candidate, || {
            self.read_flat(candidate, names)?;
            Ok(())
        })
    }

    /// Reconcile a Catalog delivery using the attributed ref and complete graph evidence.
    pub fn confirm_catalog(&self, run: Uuid, gate: Uuid, candidate: &str) -> Result<(), GitError> {
        self.confirm_observed(Attribution::Text { run, gate }, candidate, || {
            self.verify_catalog(candidate)
        })
    }

    /// Consume an explicitly rebound Minutes approval. Both original branches
    /// must still match in the same transaction that creates the private ref.
    pub fn publish_rebound_minutes(
        &self,
        delivery: &Delivery,
        now: impl Fn() -> u64,
    ) -> Result<(), GitError> {
        let Attribution::Minutes { run } = delivery.attribution else {
            return Err(GitError::InvalidInput);
        };
        if delivery.base_branch != "main"
            || self.parents(&delivery.candidate)? != [delivery.base.as_str()]
        {
            return Err(GitError::Unverified);
        }
        self.read_flat(&delivery.candidate, &["format.mjs", "format.test.mjs"])?;
        publish_ref(self, delivery, now, Some(run))?;
        self.confirm_minutes(run, &delivery.candidate, &delivery.base)
            .map_err(|_| GitError::Uncertain)
    }

    /// Reconcile Minutes by its exact attributed ref and expected two-file revision.
    pub fn confirm_minutes(&self, run: Uuid, candidate: &str, base: &str) -> Result<(), GitError> {
        self.confirm_observed(Attribution::Minutes { run }, candidate, || {
            if self.parents(candidate)? != [base] {
                return Err(GitError::Unverified);
            }
            self.read_flat(candidate, &["format.mjs", "format.test.mjs"])?;
            Ok(())
        })
    }

    fn confirm_observed(
        &self,
        attribution: Attribution,
        candidate: &str,
        verify_objects: impl FnOnce() -> Result<(), GitError>,
    ) -> Result<(), GitError> {
        validate_sha(candidate)?;
        let reference = attribution.reference();
        let wanted = format!("{candidate} {}", attribution.message());
        let check_ref = || {
            if self.exact_ref(&reference)? != candidate
                || self.line(
                    ["reflog", "show", "--format=%H %gs", &reference],
                    self.ready()?,
                )? != wanted
            {
                return Err(GitError::Unverified);
            }
            Ok(())
        };
        check_ref()?;
        verify_objects()?;
        check_ref()
    }
}

fn ensure_safe_object_import(repo: &Repository) -> Result<(), GitError> {
    // Ref writes bypass local aliases and hooks, but avoid repository configurations
    // capable of redirecting ref updates or automatic maintenance into other stores.
    let deadline = repo.ready()?;
    let options = repo.run(["config", "--local", "--null", "--list"], &[], deadline)?;
    for item in options.split(|byte| *byte == 0) {
        let key = item.split(|byte| *byte == b'\n').next().unwrap_or_default();
        if key.starts_with(b"extensions.") || key.eq_ignore_ascii_case(b"core.alternaterefscommand")
        {
            return Err(GitError::Unverified);
        }
    }
    canonical_dir(&repo.metadata.join("objects"))?;
    // Loose object bucket directories and ref/reflog parents must also be local.
    for entry in fs::read_dir(repo.metadata.join("objects"))? {
        let entry = entry?;
        let path = entry.path();
        canonical_dir(&path)?;
        if let Some(name) = entry.file_name().to_str()
            && name.len() == 2
            && name.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            for object in fs::read_dir(path)? {
                regular(&object?.path(), 8 * 1024 * 1024)?;
            }
        }
    }
    Ok(())
}

fn ensure_ref_paths(repo: &Repository, reference: &str) -> Result<(), GitError> {
    for filename in [
        repo.metadata.join(reference),
        repo.metadata.join("logs").join(reference),
    ] {
        let metadata_root = &repo.metadata;
        let relative = filename
            .strip_prefix(metadata_root)
            .map_err(|_| GitError::Unverified)?;
        let mut path = metadata_root.to_owned();
        let mut components = relative.components().peekable();
        while let Some(component) = components.next() {
            path.push(component);
            match fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    reject_link(&metadata)?;
                    if components.peek().is_none() {
                        regular(&path, 8 * 1024 * 1024)?;
                    } else if !metadata.is_dir() {
                        return Err(GitError::Unverified);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

fn publish_ref(
    destination: &Repository,
    delivery: &Delivery,
    now: impl Fn() -> u64,
    legacy_minutes: Option<Uuid>,
) -> Result<(), GitError> {
    destination.require_local()?;
    let base_ref = format!("refs/heads/{}", delivery.base_branch);
    let reference = delivery.reference();
    ensure_ref_paths(destination, &base_ref)?;
    ensure_ref_paths(destination, &reference)?;
    if destination.head(&delivery.base_branch)? != delivery.base || now() >= delivery.expires_at {
        return Err(GitError::StaleApproval);
    }
    delivery.snapshot.unchanged()?;

    let mut command = destination.command();
    command.args([
        "update-ref",
        "--no-deref",
        "--create-reflog",
        "-m",
        &delivery.attribution.message(),
        "--stdin",
    ]);
    let mut transaction = RefTransaction::start(&mut command)?;
    let mut preparation = String::new();
    writeln!(preparation, "verify {base_ref} {}", delivery.base)
        .map_err(|_| GitError::Unverified)?;
    if let Some(run) = legacy_minutes {
        for (role, sha) in [
            ("minutes", &delivery.base),
            ("inspect", &delivery.candidate),
        ] {
            let branch = format!("refs/heads/factory/{run}/{role}");
            ensure_ref_paths(destination, &branch)?;
            writeln!(preparation, "verify {branch} {sha}").map_err(|_| GitError::Unverified)?;
        }
    }
    writeln!(preparation, "create {reference} {}", delivery.candidate)
        .map_err(|_| GitError::Unverified)?;
    preparation.push_str("prepare\n");
    transaction.send(preparation.as_bytes(), b"prepare: ok\n")?;

    // Git holds the ref locks. An approval can expire while waiting for them. The file
    // and directory stamps also catch changes that were reverted while Git was preparing.
    if delivery.snapshot.unchanged().is_err()
        || destination.revalidate().is_err()
        || now() >= delivery.expires_at
    {
        transaction.send(b"abort\n", b"abort: ok\n")?;
        transaction.finish()?;
        return Err(GitError::StaleApproval);
    }

    // After commit is sent, an error cannot distinguish a lost acknowledgment from
    // an unapplied write. Recovery must inspect Git before considering a new effect.
    transaction
        .send(b"commit\n", b"commit: ok\n")
        .and_then(|()| transaction.finish())
        .map_err(|_| GitError::Uncertain)
}

fn has_ancestor(repo: &Repository, tip: &str, base: &str) -> Result<bool, GitError> {
    let deadline = repo.ready()?;
    let mut seen = BTreeSet::new();
    let mut pending = VecDeque::from([tip.to_owned()]);
    let mut found = false;
    while let Some(sha) = pending.pop_front() {
        if !seen.insert(sha.clone()) {
            continue;
        }
        if seen.len() > 32 {
            return Err(GitError::Limit);
        }
        let commit = repo.commit(&sha, deadline)?;
        if sha == base {
            found = true;
        } else {
            pending.extend(commit.parents);
        }
    }
    Ok(found)
}
