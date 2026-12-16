use forgecrade_platform::FileLease;
use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::TempDir;
use uuid::Uuid;

use crate::GitError;
use crate::command::{Git, line, private_file, run};
use crate::identity::{canonical_dir, command_path, create_dir, regular, reject_existing};
use crate::repository::{
    Mode, ObjectKind, Repository, default_deadline, validate_relative_path, validate_sha,
};

const FILE_LIMIT: u64 = 256 * 1024;
const CHANGE_LIMIT: u64 = 16 * 1024;
const MAX_TREE_ENTRIES: usize = 2048;
const MAX_TREE_BYTES: usize = 8 * 1024 * 1024;
const MARKER: &str = "forgecrade-owner-v1";
const LOCK: &str = "forgecrade.lock";
const DATE: &str = "2001-01-01T00:00:00Z";

/// A proposed replacement for a file in a leased synthetic worktree.
#[derive(Clone, Debug)]
pub struct Edit<'a> {
    /// Git path within the tree.
    pub path: &'a str,
    /// Lower-case SHA-256 of the bytes authorized for replacement.
    pub before: &'a str,
    /// The entire replacement file.
    pub text: &'a str,
}

/// An immutable commit retained under the given attempt's private ref.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitEvidence {
    /// Verified candidate commit.
    pub sha: String,
    /// Stable attempt identifier.
    pub attempt_id: Uuid,
}

/// A checkout confined to a run directory and linked to its isolated object store.
#[derive(Debug)]
pub struct Worktree {
    path: PathBuf,
    index: PathBuf,
    metadata: PathBuf,
    input: String,
    id: Uuid,
}

impl Worktree {
    /// The detached checkout path passed to a confined fixture process.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The immutable base revision.
    pub fn input(&self) -> &str {
        &self.input
    }

    /// Worktree directory, top-level entries and index bound to approval staging.
    pub fn snapshot_paths(&self) -> Result<Vec<PathBuf>, GitError> {
        canonical_dir(&self.path)?;
        let mut paths = vec![self.path.clone(), self.index.clone()];
        for item in fs::read_dir(&self.path)? {
            paths.push(item?.path());
        }
        paths.sort();
        Ok(paths)
    }
}

/// A repository created by ForgeCrade inside a dedicated fixture run directory.
pub struct IsolatedRepository {
    pub(crate) repository: Repository,
    pub(crate) run_root: PathBuf,
    config_fingerprint: String,
}

/// Observation handle for a detached checkout. Only a verified ownership marker
/// permits acquisition of a writable fixture handle.
pub struct FixtureHistory {
    inner: IsolatedRepository,
    owned: bool,
}

impl From<IsolatedRepository> for FixtureHistory {
    fn from(inner: IsolatedRepository) -> Self {
        Self { inner, owned: true }
    }
}

impl FixtureHistory {
    /// A missing marker permits evidence inspection only. An invalid marker is a conflict.
    pub fn inspect(path: &Path) -> Result<Self, GitError> {
        let repository = Repository::inspect(path)?;
        match fs::symlink_metadata(repository.metadata.join(MARKER)) {
            Ok(_) => return IsolatedRepository::open(path).map(Self::from),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        repository.require_local()?;
        let run_root = repository
            .path
            .parent()
            .ok_or(GitError::Unverified)?
            .to_owned();
        let config_fingerprint = config_digest(&repository)?;
        Ok(Self {
            inner: IsolatedRepository {
                repository,
                run_root,
                config_fingerprint,
            },
            owned: false,
        })
    }

    /// Access the original mutation capability only when owned.
    pub fn owned(&self) -> Option<&IsolatedRepository> {
        self.owned.then_some(&self.inner)
    }

    /// Inspect objects without granting authority to write the fixture.
    pub fn repository(&self) -> &Repository {
        self.inner.repository()
    }

    /// Verify the original detached worktree and exact candidate bytes.
    pub fn verify_worktree(
        &self,
        id: Uuid,
        input: &str,
        candidate: &str,
    ) -> Result<Worktree, GitError> {
        self.inner.verify_worktree(id, input, candidate)
    }

    /// Verify the immutable attempt ref and its tree.
    pub fn verify_evidence(&self, evidence: &GitEvidence) -> Result<(), GitError> {
        self.inner.verify_evidence(evidence)
    }
}

impl IsolatedRepository {
    /// Initialize a fresh SHA-1 repository beneath an existing private run directory.
    ///
    /// The provided path is the repository itself, whose worktrees use sibling UUID paths.
    /// No existing directory is overwritten. On failure, the directory may be retained.
    pub fn create(path: &Path) -> Result<Self, GitError> {
        Self::create_on_branch(path, "main")
    }

    /// Initialize a fresh isolated fixture with an explicit initial local branch.
    pub fn create_on_branch(path: &Path, branch: &str) -> Result<Self, GitError> {
        if !crate::repository::valid_branch(branch) {
            return Err(GitError::InvalidInput);
        }
        let parent = path.parent().ok_or(GitError::InvalidInput)?;
        let run_root = canonical_dir(parent)?;
        let filename = path.file_name().ok_or(GitError::InvalidInput)?;
        let path = run_root.join(filename);
        create_dir(&path)?;
        let git = Git::discover()?;
        run(
            &mut git.at(&path),
            [
                "init",
                "--template=",
                "--object-format=sha1",
                "-q",
                "-b",
                branch,
            ],
            &[],
        )?;
        let repository = Repository::inspect(&path)?;
        let config_fingerprint = config_digest(&repository)?;
        let marker = repository.metadata.join(MARKER);
        let mut owner = private_file().open(marker)?;
        writeln!(owner, "{}", repository.identity())?;
        writeln!(owner, "{config_fingerprint}")?;
        owner.sync_all()?;
        private_file().open(repository.metadata.join(LOCK))?;
        Ok(Self {
            repository,
            run_root,
            config_fingerprint,
        })
    }

    /// Reopen a Rust-owned run and verify the identity and original Git configuration.
    pub fn open(path: &Path) -> Result<Self, GitError> {
        let repository = Repository::inspect(path)?;
        let run_root = repository
            .path
            .parent()
            .ok_or(GitError::Unverified)?
            .to_owned();
        let marker = repository.metadata.join(MARKER);
        regular(&marker, 256)?;
        let marker = fs::read_to_string(marker)?;
        let config_fingerprint = config_digest(&repository)?;
        if marker != format!("{}\n{config_fingerprint}\n", repository.identity()) {
            return Err(GitError::Unverified);
        }
        repository.require_local()?;
        Ok(Self {
            repository,
            run_root,
            config_fingerprint,
        })
    }

    /// Read-only Git repository operations for the isolated object store.
    pub fn repository(&self) -> &Repository {
        &self.repository
    }

    /// Seed the empty fixture from a bounded set of ordinary files.
    pub fn seed(&self, files: &[(&str, &[u8])], message: &str) -> Result<String, GitError> {
        self.seed_as(files, message, "Forgecrade", "workflow@example.invalid")
    }

    /// Seed the fixture with its stable upstream author identity.
    ///
    /// The commit date is 2001-01-01 UTC. This preserves reference SHA values
    /// for fixtures whose commits are part of the approval protocol.
    pub fn seed_as(
        &self,
        files: &[(&str, &[u8])],
        message: &str,
        author: &str,
        email: &str,
    ) -> Result<String, GitError> {
        if message.is_empty()
            || message.contains(['\n', '\r', '\0'])
            || message.len() > 240
            || [author, email].into_iter().any(|field| {
                field.is_empty()
                    || field.len() > 100
                    || field.contains(['\n', '\r', '\0', '<', '>'])
            })
        {
            return Err(GitError::InvalidInput);
        }
        let _owner = self.lock()?;
        self.empty()?;
        let tree = self.seed_files(files)?;
        let commit = self.line([
            "-c",
            &format!("user.name={author}"),
            "-c",
            &format!("user.email={email}"),
            "commit-tree",
            &tree,
            "-m",
            message,
        ])?;
        let observed = self.repository.commit(&commit, default_deadline())?;
        if observed.tree != tree || !observed.parents.is_empty() {
            return Err(GitError::Unverified);
        }
        self.start_branch(&commit)?;
        Ok(commit)
    }

    /// Reconstruct the exact authorized base of a flat fixture without copying its checkout.
    ///
    /// A parented source commit becomes a shallow boundary in the private repository.
    pub fn reproduce_flat(
        &self,
        source: &Repository,
        base: &str,
        names: &[&str],
    ) -> Result<(), GitError> {
        let _owner = self.lock()?;
        self.empty()?;
        source.require_local()?;
        let files = source.read_flat(base, names)?;
        let commit = source.commit(base, source.ready()?)?;
        let files: Vec<_> = names
            .iter()
            .copied()
            .zip(files.iter().map(Vec::as_slice))
            .collect();
        let tree = self.seed_files(&files)?;
        if tree != commit.tree {
            return Err(GitError::Unverified);
        }
        let copied = self.write_object(ObjectKind::Commit, &commit.bytes)?;
        if copied != base {
            return Err(GitError::Unverified);
        }
        if !commit.parents.is_empty() {
            let mut shallow = private_file().open(self.repository.metadata.join("shallow"))?;
            writeln!(shallow, "{base}")?;
            shallow.sync_all()?;
        }
        self.start_branch(base)
    }

    /// Allocate a detached worktree from a verified commit and check its initial state.
    pub fn checkout(&self, id: Uuid, sha: &str) -> Result<Worktree, GitError> {
        self.checkout_guarded(id, sha, &|| Ok(()))
    }

    /// Check current authority immediately before worktree creation.
    pub fn checkout_guarded<Permit>(
        &self,
        id: Uuid,
        sha: &str,
        guard: &impl Fn() -> Result<Permit, GitError>,
    ) -> Result<Worktree, GitError> {
        let _owner = self.lock()?;
        self.verify_tree(sha)?;
        let path = self.run_root.join(id.to_string());
        reject_existing(&path)?;
        let mut arguments = vec![
            "worktree".into(),
            "add".into(),
            "--detach".into(),
            "-q".into(),
        ];
        arguments.extend([command_path(&path), sha.into()]);
        let permit = guard()?;
        self.run(arguments, &[])?;
        drop(permit);
        let worktree = self.read_worktree(id, sha)?;
        if !run(
            &mut self.worktree_command(&worktree),
            [
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignored",
            ],
            &[],
        )?
        .is_empty()
        {
            return Err(GitError::Unverified);
        }
        Ok(worktree)
    }

    /// Reconcile an interrupted checkout of the exact authorized input.
    pub fn checkout_or_verify(
        &self,
        id: Uuid,
        input: &str,
        guard: &impl Fn() -> Result<(), GitError>,
    ) -> Result<Worktree, GitError> {
        if self.run_root.join(id.to_string()).try_exists()? {
            let _owner = self.lock()?;
            self.verify_worktree(id, input, input)
        } else {
            self.checkout_guarded(id, input, guard)
        }
    }

    /// Complete only the missing edits from a retained, full-file authorization.
    /// No other workspace bytes or alternate parents are accepted.
    pub fn reconcile_edits(
        &self,
        id: Uuid,
        input: &str,
        node: &str,
        edits: &[Edit<'_>],
        guard: &impl Fn() -> Result<(), GitError>,
    ) -> Result<GitEvidence, GitError> {
        let reference = attempt_ref(id);
        if !self.run_root.join(id.to_string()).try_exists()? {
            if crate::read_archive_ref(&self.repository, &reference)?.is_some() {
                return Err(GitError::Unverified);
            }
            self.checkout_guarded(id, input, guard)?;
        }
        let _owner = self.lock()?;
        let tree = self.read_worktree(id, input)?;
        let paths = edits.iter().map(|edit| edit.path).collect::<BTreeSet<_>>();
        let names = workspace_paths(tree.path(), tree.path())?;
        if edits.is_empty()
            || edits.len() > 16
            || paths.len() != edits.len()
            || names.len() != paths.len()
            || names.iter().any(|name| !paths.contains(name.as_str()))
        {
            return Err(GitError::Unverified);
        }
        let originals = self.repository.read_flat(
            input,
            &edits.iter().map(|edit| edit.path).collect::<Vec<_>>(),
        )?;
        let mut pending = Vec::new();
        for (edit, original) in edits.iter().zip(originals) {
            validate_relative_path(edit.path)?;
            if edit.text.len() as u64 > CHANGE_LIMIT
                || edit.text.contains('\0')
                || digest(&original) != edit.before
            {
                return Err(GitError::Unverified);
            }
            let bytes = working_file(tree.path(), edit.path, CHANGE_LIMIT)?;
            if bytes == original {
                pending.push(edit);
            } else if bytes != edit.text.as_bytes() {
                return Err(GitError::Unverified);
            }
        }
        if let Some(sha) = crate::read_archive_ref(&self.repository, &reference)? {
            if !pending.is_empty() || self.repository.parents(&sha)? != [input] {
                return Err(GitError::Unverified);
            }
            self.verify_worktree(id, input, &sha)?;
            return Ok(GitEvidence {
                attempt_id: id,
                sha,
            });
        }
        for edit in pending {
            Self::replace_edit(&tree, edit, guard)?;
        }
        self.record_checked(&tree, node, &paths.into_iter().collect::<Vec<_>>(), guard)
    }

    /// Verify a recorded checkout and the bytes of its full candidate commit.
    pub fn verify_worktree(
        &self,
        id: Uuid,
        input: &str,
        candidate: &str,
    ) -> Result<Worktree, GitError> {
        self.ready()?;
        let worktree = self.read_worktree(id, input)?;
        let entries = self.verify_tree(candidate)?;
        let names = workspace_paths(worktree.path(), &worktree.path)?;
        if names.len() != entries.len() {
            return Err(GitError::Unverified);
        }
        for entry in entries {
            if !names.contains(&entry.path) {
                return Err(GitError::Unverified);
            }
            let bytes = working_file(&worktree.path, &entry.path, FILE_LIMIT)?;
            if crate::repository::object_sha(ObjectKind::Blob, &bytes) != entry.sha {
                return Err(GitError::Unverified);
            }
        }
        Ok(worktree)
    }

    /// Replace the explicitly scoped files, record a commit and retain its attempt ref.
    pub fn record(
        &self,
        worktree: &Worktree,
        node: &str,
        edits: &[Edit<'_>],
    ) -> Result<GitEvidence, GitError> {
        self.record_guarded(worktree, node, edits, &|| Ok(()))
    }

    /// Recheck authority before edits, object writes, commits and ref creation.
    pub fn record_guarded<Permit>(
        &self,
        worktree: &Worktree,
        node: &str,
        edits: &[Edit<'_>],
        guard: &impl Fn() -> Result<Permit, GitError>,
    ) -> Result<GitEvidence, GitError> {
        let _owner = self.lock()?;
        let tree = self.verify_worktree(worktree.id, &worktree.input, &worktree.input)?;
        let mut names = BTreeSet::new();
        if edits.is_empty() || edits.len() > 16 {
            return Err(GitError::InvalidInput);
        }
        for edit in edits {
            validate_relative_path(edit.path)?;
            if !names.insert(edit.path)
                || edit.text.len() as u64 > CHANGE_LIMIT
                || edit.text.contains('\0')
                || digest(&working_file(&tree.path, edit.path, CHANGE_LIMIT)?) != edit.before
            {
                return Err(GitError::Unverified);
            }
        }
        for edit in edits {
            Self::replace_edit(&tree, edit, guard)?;
        }
        self.record_checked(&tree, node, &names.into_iter().collect::<Vec<_>>(), guard)
    }

    fn replace_edit<Permit>(
        tree: &Worktree,
        edit: &Edit<'_>,
        guard: &impl Fn() -> Result<Permit, GitError>,
    ) -> Result<(), GitError> {
        let path = tree.path.join(edit.path);
        let parent = canonical_dir(path.parent().ok_or(GitError::InvalidInput)?)?;
        // An interrupted staging file cannot become an untracked checkout path.
        let scratch = canonical_dir(tree.path.parent().ok_or(GitError::InvalidInput)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if fs::metadata(&scratch)?.dev() != fs::metadata(&parent)?.dev() {
                return Err(GitError::Unverified);
            }
        }
        let mut staging = tempfile::Builder::new()
            .prefix(".edit-")
            .tempfile_in(&scratch)?;
        let previous = regular(&path, CHANGE_LIMIT)?;
        staging.as_file().set_permissions(previous.permissions())?;
        staging.write_all(edit.text.as_bytes())?;
        staging.as_file().sync_all()?;
        if digest(&working_file(&tree.path, edit.path, CHANGE_LIMIT)?) != edit.before {
            return Err(GitError::Unverified);
        }
        let _permit = guard()?;
        if parent != canonical_dir(path.parent().ok_or(GitError::InvalidInput)?)?
            || digest(&working_file(&tree.path, edit.path, CHANGE_LIMIT)?) != edit.before
        {
            return Err(GitError::Unverified);
        }
        staging.persist(path).map_err(|error| error.error)?;
        #[cfg(unix)]
        {
            fs::File::open(parent)?.sync_all()?;
            fs::File::open(scratch)?.sync_all()?;
        }
        Ok(())
    }

    /// Commit already-written confined fixture outputs using a separate index.
    ///
    /// Every other path must match the input. The verified worktree HEAD and real index
    /// remain at that input. This method does not execute files from the worktree.
    pub fn record_existing(
        &self,
        worktree: &Worktree,
        node: &str,
        paths: &[&str],
    ) -> Result<GitEvidence, GitError> {
        let _owner = self.lock()?;
        self.record_checked(worktree, node, paths, &|| Ok(()))
    }

    /// Retain the verified aggregate commit under its private attempt ref.
    pub fn retain(&self, id: Uuid, sha: &str) -> Result<GitEvidence, GitError> {
        let _owner = self.lock()?;
        self.verify_tree(sha)?;
        self.run(["update-ref", "--no-deref", &attempt_ref(id), sha, ""], &[])?;
        Ok(GitEvidence {
            sha: sha.to_owned(),
            attempt_id: id,
        })
    }

    /// Read the durable private attempt ref and verify it identifies the expected commit.
    pub fn verify_evidence(&self, evidence: &GitEvidence) -> Result<(), GitError> {
        if self
            .repository
            .exact_ref(&attempt_ref(evidence.attempt_id))?
            != evidence.sha
        {
            return Err(GitError::Unverified);
        }
        self.verify_tree(&evidence.sha)?;
        Ok(())
    }

    /// Merge verified commits in the declared parent order inside the isolated object store.
    pub fn join(&self, parents: &[&str]) -> Result<String, GitError> {
        self.join_guarded(parents, &|| Ok(()))
    }

    /// Hold a fresh authorization permit through each object-producing command.
    pub fn join_guarded<Permit>(
        &self,
        parents: &[&str],
        guard: &impl Fn() -> Result<Permit, GitError>,
    ) -> Result<String, GitError> {
        if parents.is_empty() || parents.len() > 4 {
            return Err(GitError::InvalidInput);
        }
        let _owner = self.lock()?;
        for parent in parents {
            self.verify_tree(parent)?;
        }
        let mut current = parents[0].to_owned();
        for other in &parents[1..] {
            if current == *other {
                continue;
            }
            let permit = guard()?;
            let tree = self
                .line(["merge-tree", "--write-tree", &current, other])
                .map_err(|error| match error {
                    GitError::Exit(Some(1)) => GitError::Collision,
                    other => other,
                })?;
            drop(permit);
            let _permit = guard()?;
            current = self.commit_tree(&tree, &[&current, other], "Join verified tasks")?;
        }
        self.verify_tree(&current)?;
        Ok(current)
    }

    fn record_checked<Permit>(
        &self,
        worktree: &Worktree,
        node: &str,
        paths: &[&str],
        guard: &impl Fn() -> Result<Permit, GitError>,
    ) -> Result<GitEvidence, GitError> {
        let worktree = self.read_worktree(worktree.id, &worktree.input)?;
        let expected = self.verify_tree(&worktree.input)?;
        let workspace = workspace_paths(&worktree.path, &worktree.path)?;
        let allowed: BTreeSet<_> = paths.iter().copied().collect();
        if workspace.len() != expected.len()
            || paths.is_empty()
            || paths.len() > 16
            || allowed.len() != paths.len()
            || node.len() > 160
            || node.is_empty()
            || node.contains(['\n', '\r', '\0'])
        {
            return Err(GitError::Unverified);
        }
        let permit = guard()?;
        let index = TempDir::new_in(&self.run_root)?;
        drop(permit);
        let git = || {
            let mut git = self.worktree_command(&worktree);
            git.env("GIT_INDEX_FILE", command_path(&index.path().join("index")));
            git
        };
        let permit = guard()?;
        run(&mut git(), ["read-tree", &worktree.input], &[])?;
        drop(permit);
        let mut changed = Vec::new();
        for entry in expected {
            if !workspace.contains(&entry.path) {
                return Err(GitError::Unverified);
            }
            let bytes = working_file(&worktree.path, &entry.path, FILE_LIMIT)?;
            let hash = crate::repository::object_sha(ObjectKind::Blob, &bytes);
            if hash == entry.sha {
                continue;
            }
            if !allowed.contains(entry.path.as_str()) || bytes.len() as u64 > CHANGE_LIMIT {
                return Err(GitError::Unverified);
            }
            let permit = guard()?;
            let sha = self.write_object(ObjectKind::Blob, &bytes)?;
            drop(permit);
            let mode = if entry.executable { "100755" } else { "100644" };
            let _permit = guard()?;
            run(
                &mut git(),
                [
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    mode,
                    &sha,
                    &entry.path,
                ],
                &[],
            )?;
            changed.push(entry.path);
        }
        if changed.len() != allowed.len() {
            return Err(GitError::Unverified);
        }
        let permit = guard()?;
        let tree = line(run(&mut git(), ["write-tree"], &[])?)?;
        drop(permit);
        let permit = guard()?;
        let commit = self.commit_tree(&tree, &[&worktree.input], node)?;
        drop(permit);
        let observed = self.repository.changed_paths(&worktree.input, &commit)?;
        if observed.iter().map(String::as_str).collect::<BTreeSet<_>>() != allowed
            || self.repository.parents(&commit)? != [worktree.input.as_str()]
        {
            return Err(GitError::Unverified);
        }
        self.verify_worktree(worktree.id, &worktree.input, &commit)?;
        let _permit = guard()?;
        self.run(
            [
                "update-ref",
                "--no-deref",
                &attempt_ref(worktree.id),
                &commit,
                "",
            ],
            &[],
        )?;
        Ok(GitEvidence {
            sha: commit,
            attempt_id: worktree.id,
        })
    }

    fn read_worktree(&self, id: Uuid, sha: &str) -> Result<Worktree, GitError> {
        validate_sha(sha)?;
        let path = canonical_dir(&self.run_root.join(id.to_string()))?;
        let locator = path.join(".git");
        regular(&locator, 4096)?;
        let bytes = fs::read(&locator)?;
        let text = line(bytes)?;
        let metadata = canonical_dir(Path::new(
            text.strip_prefix("gitdir: ").ok_or(GitError::Unverified)?,
        ))?;
        let common = &self.repository.metadata;
        if metadata.parent() != Some(&common.join("worktrees"))
            || metadata.file_name() != Some(OsStr::new(&id.to_string()))
        {
            return Err(GitError::Unverified);
        }
        let index = metadata.join("index");
        regular(&index, 2 * 1024 * 1024)?;
        regular(&metadata.join("HEAD"), 1024)?;
        if fs::read_to_string(metadata.join("HEAD"))? != format!("{sha}\n") {
            return Err(GitError::Unverified);
        }
        let commondir = metadata.join("commondir");
        regular(&commondir, 16)?;
        if fs::read_to_string(commondir)? != "../..\n" {
            return Err(GitError::Unverified);
        }
        Ok(Worktree {
            path,
            index,
            metadata,
            input: sha.to_owned(),
            id,
        })
    }

    fn worktree_command(&self, worktree: &Worktree) -> std::process::Command {
        self.repository
            .git
            .explicit(&worktree.path, &worktree.metadata)
    }

    pub(crate) fn ready(&self) -> Result<(), GitError> {
        self.repository.ready()?;
        if config_digest(&self.repository)? != self.config_fingerprint
            || canonical_dir(&self.run_root)? != self.run_root
        {
            return Err(GitError::Unverified);
        }
        Ok(())
    }

    pub(crate) fn lock(&self) -> Result<FileLease, GitError> {
        self.ready()?;
        let lock = self.repository.metadata.join(LOCK);
        regular(&lock, 0)?;
        let file = OpenOptions::new().read(true).write(true).open(lock)?;
        let file = FileLease::acquire(file).map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => GitError::Busy,
            std::fs::TryLockError::Error(error) => GitError::Io(error),
        })?;
        self.ready()?;
        Ok(file)
    }

    fn empty(&self) -> Result<(), GitError> {
        if self.run(["for-each-ref"], &[])?.is_empty()
            && fs::read_dir(&self.repository.path)?.count() == 1
        {
            Ok(())
        } else {
            Err(GitError::Unverified)
        }
    }

    fn seed_files(&self, files: &[(&str, &[u8])]) -> Result<String, GitError> {
        let mut names = BTreeSet::new();
        if files.is_empty() || files.len() > 32 {
            return Err(GitError::InvalidInput);
        }
        for &(name, bytes) in files {
            validate_relative_path(name)?;
            if !names.insert(name) || bytes.len() as u64 > FILE_LIMIT {
                return Err(GitError::InvalidInput);
            }
        }
        for &(name, bytes) in files {
            let path = self.repository.path.join(name);
            let mut parent = self.repository.path.clone();
            for component in name
                .rsplit_once('/')
                .map_or("", |(parent, _)| parent)
                .split('/')
                .filter(|part| !part.is_empty())
            {
                parent.push(component);
                match create_dir(&parent) {
                    Ok(()) => {}
                    Err(GitError::Io(error))
                        if error.kind() == std::io::ErrorKind::AlreadyExists =>
                    {
                        canonical_dir(&parent)?;
                    }
                    Err(error) => return Err(error),
                }
            }
            private_file().open(path)?.write_all(bytes)?;
            let sha = self.write_object(ObjectKind::Blob, bytes)?;
            self.run(
                ["update-index", "--add", "--cacheinfo", "100644", &sha, name],
                &[],
            )?;
        }
        self.line(["write-tree"])
    }

    fn start_branch(&self, commit: &str) -> Result<(), GitError> {
        let head = self.repository.metadata.join("HEAD");
        regular(&head, 1024)?;
        let head = line(fs::read(head)?)?;
        let branch = head
            .strip_prefix("ref: refs/heads/")
            .ok_or(GitError::Unverified)?;
        if !crate::repository::valid_branch(branch) {
            return Err(GitError::Unverified);
        }
        let reference = format!("refs/heads/{branch}");
        self.run(["update-ref", "--no-deref", &reference, commit, ""], &[])?;
        if self.repository.head(branch)? != commit {
            return Err(GitError::Unverified);
        }
        Ok(())
    }

    fn write_object(&self, kind: ObjectKind, bytes: &[u8]) -> Result<String, GitError> {
        let written = line(self.run(["hash-object", "-t", kind.name(), "-w", "--stdin"], bytes)?)?;
        if written != crate::repository::object_sha(kind, bytes) {
            return Err(GitError::Unverified);
        }
        Ok(written)
    }

    fn commit_tree(&self, tree: &str, parents: &[&str], message: &str) -> Result<String, GitError> {
        validate_sha(tree)?;
        let mut args = vec!["commit-tree", tree, "-m", message];
        for parent in parents {
            validate_sha(parent)?;
            args.extend(["-p", parent]);
        }
        let sha = self.line(args)?;
        let commit = self.repository.commit(&sha, default_deadline())?;
        if commit.tree != tree || commit.parents != parents {
            return Err(GitError::Unverified);
        }
        Ok(sha)
    }

    pub(crate) fn verify_tree(&self, sha: &str) -> Result<Vec<VerifiedFile>, GitError> {
        verify_tree(&self.repository, sha)
    }

    pub(crate) fn run(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: &[u8],
    ) -> Result<Vec<u8>, GitError> {
        self.ready()?;
        let mut git = self.repository.command();
        git.env("GIT_AUTHOR_DATE", DATE)
            .env("GIT_COMMITTER_DATE", DATE)
            .args(["-c", "core.protectNTFS=true", "-c", "core.protectHFS=true"]);
        run(&mut git, args, input)
    }

    fn line(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<String, GitError> {
        line(self.run(args, &[])?)
    }
}

pub(crate) struct VerifiedFile {
    pub(crate) path: String,
    pub(crate) sha: String,
    pub(crate) executable: bool,
}

pub(crate) fn verify_tree(repo: &Repository, sha: &str) -> Result<Vec<VerifiedFile>, GitError> {
    let deadline = repo.ready()?;
    let tree = repo.commit(sha, deadline)?.tree;
    // The full Catalog graph receives the same authenticated file coverage
    // through one bounded batch.
    let root = repo.tree(&tree, deadline)?;
    if root.len() == 3
        && root.iter().any(|entry| {
            entry.mode == Mode::Tree
                && entry.name == b"library"
                && entry.sha == crate::catalog::CATALOG_TREE
        })
    {
        return repo.catalog_files(sha);
    }
    let mut pending = VecDeque::from([(String::new(), tree)]);
    let mut files = Vec::new();
    let mut count = 0;
    let mut total_bytes = 0;
    while let Some((parent, tree)) = pending.pop_front() {
        let entries = repo.tree(&tree, deadline)?;
        count += entries.len();
        if count > MAX_TREE_ENTRIES {
            return Err(GitError::Limit);
        }
        for entry in entries {
            let name = String::from_utf8(entry.name)?;
            let path = if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            };
            validate_relative_path(&path)?;
            match entry.mode {
                Mode::Tree => pending.push_back((path, entry.sha)),
                Mode::File | Mode::Executable => {
                    let bytes = repo.object(ObjectKind::Blob, &entry.sha, FILE_LIMIT, deadline)?;
                    total_bytes += bytes.len();
                    if total_bytes > MAX_TREE_BYTES {
                        return Err(GitError::Limit);
                    }
                    files.push(VerifiedFile {
                        path,
                        sha: entry.sha,
                        executable: entry.mode == Mode::Executable,
                    });
                }
                Mode::Submodule | Mode::Symlink => return Err(GitError::Unverified),
            }
        }
    }
    repo.revalidate()?;
    Ok(files)
}

fn config_digest(repo: &Repository) -> Result<String, GitError> {
    let config = repo.metadata.join("config");
    regular(&config, 64 * 1024)?;
    Ok(digest(&fs::read(config)?))
}

fn digest(bytes: &[u8]) -> String {
    crate::repository::hex(&Sha256::digest(bytes))
}

fn attempt_ref(id: Uuid) -> String {
    format!("refs/forgecrade/attempts/{id}")
}

fn working_file(root: &Path, path: &str, limit: u64) -> Result<Vec<u8>, GitError> {
    validate_relative_path(path)?;
    let path = root.join(path);
    canonical_dir(path.parent().ok_or(GitError::InvalidInput)?)?;
    regular(&path, limit)?;
    let bytes = fs::read(&path)?;
    if bytes.len() as u64 > limit {
        return Err(GitError::Limit);
    }
    Ok(bytes)
}

fn workspace_paths(root: &Path, path: &Path) -> Result<BTreeSet<String>, GitError> {
    let mut pending = Vec::from([path.to_owned()]);
    let mut entries = BTreeSet::new();
    let mut count = 0;
    while let Some(path) = pending.pop() {
        canonical_dir(&path)?;
        for entry in fs::read_dir(&path)? {
            count += 1;
            if count > MAX_TREE_ENTRIES {
                return Err(GitError::Limit);
            }
            let entry = entry?;
            let path = entry.path();
            if path == root.join(".git") {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let relative = path.strip_prefix(root).map_err(|_| GitError::Unverified)?;
                let name = relative
                    .to_str()
                    .ok_or(GitError::InvalidInput)?
                    .replace('\\', "/");
                validate_relative_path(&name)?;
                entries.insert(name);
            } else {
                return Err(GitError::Unverified);
            }
        }
    }
    Ok(entries)
}
