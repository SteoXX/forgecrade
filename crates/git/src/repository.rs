use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use sha1::{Digest, Sha1};

use crate::GitError;
use crate::command::{Git, TIMEOUT, line, output_before};
use crate::identity::{canonical_dir, command_path, fingerprint, regular, reject_existing};

const BLOB_LIMIT: u64 = 256 * 1024;
const METADATA_LIMIT: u64 = 512 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(4);

/// One direct local branch and its observed commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Branch {
    /// Name under `refs/heads/`.
    pub name: String,
    /// Full lower-case SHA-1.
    pub sha: String,
    /// The commit contains `package.json` or `index.mjs`.
    pub node: bool,
}

/// A read-only identity for an explicitly selected standalone Git repository.
#[derive(Clone)]
pub struct Repository {
    pub(crate) git: Git,
    pub(crate) path: PathBuf,
    pub(crate) metadata: PathBuf,
    scope: String,
    identity: String,
    deadline: Option<Instant>,
}

impl Repository {
    /// Open a canonical SHA-1 checkout with a local object store.
    ///
    /// The last path component is the registered project name. Linked worktrees, shared
    /// object directories and symlinked paths are rejected. No sibling is opened.
    pub fn inspect(path: &Path) -> Result<Self, GitError> {
        Self::open(path, None)
    }

    /// Open the checkout while respecting the caller's overall operation deadline.
    ///
    /// Subsequent operations on this handle share the same deadline.
    pub fn inspect_before(path: &Path, deadline: Instant) -> Result<Self, GitError> {
        Self::open(path, Some(deadline))
    }

    /// Replace the handle's operation deadline.
    #[must_use]
    pub fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    fn open(path: &Path, deadline: Option<Instant>) -> Result<Self, GitError> {
        let path = canonical_dir(path)?;
        let name = path
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or(GitError::InvalidInput)?;
        if !valid_project_name(name) {
            return Err(GitError::InvalidInput);
        }
        let root = path.parent().ok_or(GitError::InvalidInput)?;
        if root.parent().is_none() {
            return Err(GitError::InvalidInput);
        }
        let metadata = path.join(".git");
        let (scope, identity) = check_identity(root, &path, &metadata)?;
        let repo = Self {
            git: Git::discover()?,
            path,
            metadata,
            scope,
            identity,
            deadline,
        };
        let deadline = repo.deadline()?;
        repo.check_config(deadline)?;
        let format = repo.line(["rev-parse", "--show-object-format"], deadline)?;
        let top = repo.line(["rev-parse", "--show-toplevel"], deadline)?;
        let git_dir = repo.line(["rev-parse", "--absolute-git-dir"], deadline)?;
        if format != "sha1"
            || canonical_dir(Path::new(&top))? != repo.path
            || canonical_dir(Path::new(&git_dir))? != repo.metadata
        {
            return Err(GitError::Unverified);
        }
        repo.revalidate()?;
        Ok(repo)
    }

    /// Path to the inspected checkout.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Fingerprint of the parent directory used to scope the project registry.
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// Fingerprint of the checkout, Git metadata and object store directories.
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// Check that the originally inspected directories still identify the same checkout.
    pub fn revalidate(&self) -> Result<(), GitError> {
        self.deadline()?;
        let root = self.path.parent().ok_or(GitError::Unverified)?;
        let (scope, identity) = check_identity(root, &self.path, &self.metadata)?;
        if self.scope != scope || self.identity != identity {
            return Err(GitError::Unverified);
        }
        Ok(())
    }

    /// Require a repository without configured remotes.
    pub fn require_local(&self) -> Result<(), GitError> {
        let deadline = self.ready()?;
        let remotes = self.run(["remote"], &[], deadline)?;
        if !remotes.is_empty() {
            return Err(GitError::Unverified);
        }
        self.revalidate()
    }

    /// List direct local branches and committed stack hints without visiting the worktree.
    pub fn branches(&self) -> Result<Vec<Branch>, GitError> {
        let deadline = self.ready()?;
        let rows = self.run(
            [
                "for-each-ref",
                "--format=%(refname:strip=2)%00%(objectname)%00%(objecttype)%00%(symref)",
                "refs/heads/",
            ],
            &[],
            deadline,
        )?;
        let mut branches = read_branches(&rows)?;
        if !branches.is_empty() {
            let queries: String = branches
                .iter()
                .flat_map(|branch| {
                    [
                        format!("{}:package.json\n", branch.sha),
                        format!("{}:index.mjs\n", branch.sha),
                    ]
                })
                .collect();
            let types = self.run(
                ["cat-file", "--batch-check=%(objecttype)"],
                queries.as_bytes(),
                deadline,
            )?;
            let types: Vec<_> = types.split_terminator_byte(b'\n').collect();
            if types.len() != branches.len() * 2 {
                return Err(GitError::Unverified);
            }
            for (branch, types) in branches.iter_mut().zip(types.as_chunks::<2>().0) {
                branch.node = types.contains(&b"blob".as_slice());
            }
        }
        self.revalidate()?;
        Ok(branches)
    }

    /// Resolve a direct local branch to its full commit SHA.
    pub fn head(&self, branch: &str) -> Result<String, GitError> {
        if !valid_branch(branch) {
            return Err(GitError::InvalidInput);
        }
        let deadline = self.ready()?;
        let sha = self.direct_ref(&format!("refs/heads/{branch}"), deadline)?;
        self.revalidate()?;
        Ok(sha)
    }

    /// Read up to 256 KiB from an ordinary file within an authenticated SHA-1 commit.
    ///
    /// Paths use Git's forward-slash syntax. The commit, intermediate trees and blob
    /// must each match their object ID. Symlinks and submodules are excluded.
    pub fn read_blob(&self, sha: &str, path: &str) -> Result<Vec<u8>, GitError> {
        let deadline = self.ready()?;
        let commit = self.commit(sha, deadline)?;
        let entry = self.entry(&commit.tree, path, deadline)?;
        if !entry.is_blob() {
            return Err(GitError::Missing);
        }
        let blob = self.object(ObjectKind::Blob, &entry.sha, BLOB_LIMIT, deadline)?;
        self.revalidate()?;
        Ok(blob)
    }

    /// Read the exact flat set of non-executable files from a verified commit.
    ///
    /// Bytes are returned in the order of `names`. Extra paths, symlinks and executable
    /// entries cause the operation to fail.
    pub fn read_flat(&self, sha: &str, names: &[&str]) -> Result<Vec<Vec<u8>>, GitError> {
        let deadline = self.ready()?;
        let commit = self.commit(sha, deadline)?;
        let entries = self.tree(&commit.tree, deadline)?;
        if names.is_empty()
            || entries.len() != names.len()
            || names.iter().collect::<BTreeSet<_>>().len() != names.len()
        {
            return Err(GitError::Unverified);
        }
        let result = names
            .iter()
            .map(|&name| {
                validate_relative_path(name)?;
                let entry = entries
                    .iter()
                    .find(|entry| entry.mode == Mode::File && entry.name == name.as_bytes())
                    .ok_or(GitError::Missing)?;
                self.object(ObjectKind::Blob, &entry.sha, BLOB_LIMIT, deadline)
            })
            .collect::<Result<_, _>>()?;
        self.revalidate()?;
        Ok(result)
    }

    /// Read exactly the named ordinary files from a verified commit tree.
    ///
    /// The caller's path order determines the output. Extra contents, executable entries,
    /// symlinks, submodules and duplicate paths fail validation.
    pub fn read_exact_snapshot(&self, sha: &str, paths: &[&str]) -> Result<Vec<Vec<u8>>, GitError> {
        let files = crate::fixture::verify_tree(self, sha)?;
        if files.len() != paths.len()
            || paths.iter().collect::<BTreeSet<_>>().len() != paths.len()
            || files.iter().any(|file| file.executable)
        {
            return Err(GitError::Unverified);
        }
        let deadline = self.ready()?;
        let bytes = paths
            .iter()
            .map(|&path| {
                let file = files
                    .iter()
                    .find(|file| file.path == path)
                    .ok_or(GitError::Missing)?;
                self.object(ObjectKind::Blob, &file.sha, BLOB_LIMIT, deadline)
            })
            .collect::<Result<_, _>>()?;
        self.revalidate()?;
        Ok(bytes)
    }

    /// Read a fully qualified local branch or ForgeCrade reference.
    pub fn exact_ref(&self, reference: &str) -> Result<String, GitError> {
        if !allowed_ref(reference) {
            return Err(GitError::InvalidInput);
        }
        let sha = self.direct_ref(reference, self.ready()?)?;
        self.revalidate()?;
        Ok(sha)
    }

    /// List all changed paths, including both sides of renames, between two commits.
    pub fn changed_paths(&self, base: &str, candidate: &str) -> Result<Vec<String>, GitError> {
        validate_sha(base)?;
        validate_sha(candidate)?;
        let deadline = self.ready()?;
        self.commit(base, deadline)?;
        self.commit(candidate, deadline)?;
        let bytes = self.run(
            [
                "diff-tree",
                "--no-commit-id",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--ignore-submodules=none",
                "--name-only",
                "-r",
                "-z",
                base,
                candidate,
                "--",
            ],
            &[],
            deadline,
        )?;
        self.revalidate()?;
        split_paths(&bytes)
    }

    /// Read a bounded Git diff without external diff drivers or text conversion.
    pub fn diff(&self, base: &str, candidate: &str) -> Result<String, GitError> {
        validate_sha(base)?;
        validate_sha(candidate)?;
        let deadline = self.ready()?;
        self.commit(base, deadline)?;
        self.commit(candidate, deadline)?;
        let bytes = self.run(
            [
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--no-renames",
                "--ignore-submodules=none",
                base,
                candidate,
                "--",
            ],
            &[],
            deadline,
        )?;
        self.revalidate()?;
        Ok(String::from_utf8(bytes)?)
    }

    /// Read a commit's ordered parents from its authenticated bytes.
    pub fn parents(&self, sha: &str) -> Result<Vec<String>, GitError> {
        let deadline = self.ready()?;
        let parents = self.commit(sha, deadline)?.parents;
        self.revalidate()?;
        Ok(parents)
    }

    pub(crate) fn command(&self) -> Command {
        self.git.explicit(&self.path, &self.metadata)
    }

    pub(crate) fn deadline(&self) -> Result<Instant, GitError> {
        let now = Instant::now();
        let deadline = self.deadline.unwrap_or(now + READ_TIMEOUT);
        if deadline <= now {
            return Err(GitError::Timeout);
        }
        Ok(deadline)
    }

    pub(crate) fn ready(&self) -> Result<Instant, GitError> {
        self.revalidate()?;
        let deadline = self.deadline()?;
        self.check_config(deadline)?;
        Ok(deadline)
    }

    pub(crate) fn run(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: &[u8],
        deadline: Instant,
    ) -> Result<Vec<u8>, GitError> {
        output_before(self.command().args(args), input, METADATA_LIMIT, deadline)
    }

    pub(crate) fn line(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        deadline: Instant,
    ) -> Result<String, GitError> {
        line(self.run(args, &[], deadline)?)
    }

    pub(crate) fn direct_ref(
        &self,
        reference: &str,
        deadline: Instant,
    ) -> Result<String, GitError> {
        let row = String::from_utf8(self.run(
            [
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
                reference,
            ],
            &[],
            deadline,
        )?)?;
        if row.is_empty() {
            return Err(GitError::Missing);
        }
        let row = row
            .strip_suffix('\n')
            .filter(|row| !row.contains(['\n', '\r']))
            .ok_or(GitError::Unverified)?;
        let mut fields = row.split('\0');
        match (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) {
            (Some(name), Some(sha), Some("commit"), Some(""), None)
                if name == reference && validate_sha(sha).is_ok() =>
            {
                Ok(sha.to_owned())
            }
            _ => Err(GitError::Unverified),
        }
    }

    pub(crate) fn check_config(&self, deadline: Instant) -> Result<(), GitError> {
        let config = self.metadata.join("config");
        #[cfg(target_os = "linux")]
        {
            let metadata = regular(&config, 64 * 1024)?;
            if crate::identity::default_worktree_config(&config, &metadata) {
                return if Instant::now() >= deadline {
                    Err(GitError::Timeout)
                } else {
                    Ok(())
                };
            }
        }
        #[cfg(not(target_os = "linux"))]
        regular(&config, 64 * 1024)?;
        let options = output_before(
            self.git
                .at(&self.path)
                .args(["config", "--file"])
                .arg(command_path(&config))
                .args(["--no-includes", "--null", "--list"]),
            &[],
            128 * 1024,
            deadline,
        )?;
        for entry in options.split_terminator_byte(b'\0') {
            let key = entry
                .split(|byte| *byte == b'\n')
                .next()
                .unwrap_or_default();
            if key.starts_with(b"include.")
                || key.starts_with(b"includeif.")
                || key.eq_ignore_ascii_case(b"core.worktree")
                || key.eq_ignore_ascii_case(b"extensions.partialclone")
                || key.eq_ignore_ascii_case(b"extensions.worktreeconfig")
                || key.eq_ignore_ascii_case(b"extensions.refstorage")
                || key.ends_with(b".promisor") && key.starts_with(b"remote.")
            {
                return Err(GitError::Unverified);
            }
        }
        Ok(())
    }

    pub(crate) fn commit(&self, sha: &str, deadline: Instant) -> Result<Commit, GitError> {
        let bytes = self.object(ObjectKind::Commit, sha, METADATA_LIMIT, deadline)?;
        let headers = bytes.split(|byte| *byte == b'\n');
        let mut headers = headers.peekable();
        let tree = headers
            .next()
            .and_then(|line| line.strip_prefix(b"tree "))
            .ok_or(GitError::Unverified)?;
        let tree = parse_sha(tree)?.to_owned();
        let mut parents = Vec::new();
        while let Some(parent) = headers
            .peek()
            .and_then(|line| line.strip_prefix(b"parent "))
        {
            parents.push(parse_sha(parent)?.to_owned());
            headers.next();
        }
        if !headers
            .next()
            .is_some_and(|line| line.starts_with(b"author "))
            || !headers
                .next()
                .is_some_and(|line| line.starts_with(b"committer "))
        {
            return Err(GitError::Unverified);
        }
        for header in headers.take_while(|line| !line.is_empty()) {
            if header.starts_with(b"parent ") || header.starts_with(b"tree ") {
                return Err(GitError::Unverified);
            }
        }
        Ok(Commit {
            tree,
            parents,
            bytes,
        })
    }

    pub(crate) fn tree(&self, sha: &str, deadline: Instant) -> Result<Vec<TreeEntry>, GitError> {
        let bytes = self.object(ObjectKind::Tree, sha, METADATA_LIMIT, deadline)?;
        let mut entries = Vec::new();
        let mut rest = bytes.as_slice();
        let mut names = BTreeSet::new();
        while !rest.is_empty() {
            let (mode, entry) = split_byte(rest, b' ').ok_or(GitError::Unverified)?;
            let (name, entry) = split_byte(entry, 0).ok_or(GitError::Unverified)?;
            let (raw_sha, next) = entry.split_at_checked(20).ok_or(GitError::Unverified)?;
            rest = next;
            if name.is_empty()
                || name == b"."
                || name == b".."
                || name.contains(&b'/')
                || !names.insert(name)
            {
                return Err(GitError::Unverified);
            }
            let mode = match mode {
                b"100644" => Mode::File,
                b"100755" => Mode::Executable,
                b"40000" => Mode::Tree,
                b"120000" => Mode::Symlink,
                b"160000" => Mode::Submodule,
                _ => return Err(GitError::Unverified),
            };
            entries.push(TreeEntry {
                mode,
                name: name.to_vec(),
                sha: hex(raw_sha),
            });
        }
        Ok(entries)
    }

    fn entry(&self, tree: &str, path: &str, deadline: Instant) -> Result<TreeEntry, GitError> {
        validate_relative_path(path)?;
        let mut tree = tree.to_owned();
        let mut parts = path.split('/').peekable();
        while let Some(segment) = parts.next() {
            let entry = self
                .tree(&tree, deadline)?
                .into_iter()
                .find(|entry| entry.name == segment.as_bytes())
                .ok_or(GitError::Missing)?;
            if parts.peek().is_none() {
                return Ok(entry);
            }
            if entry.mode != Mode::Tree {
                return Err(GitError::Missing);
            }
            tree = entry.sha;
        }
        Err(GitError::Missing)
    }

    pub(crate) fn object(
        &self,
        kind: ObjectKind,
        sha: &str,
        limit: u64,
        deadline: Instant,
    ) -> Result<Vec<u8>, GitError> {
        validate_sha(sha)?;
        let bytes = output_before(
            self.command().args(["cat-file", kind.name(), sha]),
            &[],
            limit,
            deadline,
        )
        .map_err(|error| match error {
            GitError::Exit(_) => GitError::Missing,
            other => other,
        })?;
        if object_sha(kind, &bytes) != sha {
            return Err(GitError::Unverified);
        }
        Ok(bytes)
    }
}

fn check_identity(root: &Path, path: &Path, metadata: &Path) -> Result<(String, String), GitError> {
    let objects = metadata.join("objects");
    let info = objects.join("info");
    for folder in [&info, &objects.join("pack"), &metadata.join("refs")] {
        canonical_dir(folder)?;
    }
    for disallowed in [
        metadata.join("commondir"),
        metadata.join("config.worktree"),
        metadata.join("info/grafts"),
        objects.join("info/alternates"),
        objects.join("info/http-alternates"),
    ] {
        reject_existing(&disallowed)?;
    }
    for optional_file in ["packed-refs", "shallow"] {
        let file = metadata.join(optional_file);
        match regular(&file, 8 * 1024 * 1024) {
            Ok(_) => {}
            Err(GitError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    regular(&metadata.join("HEAD"), 1024)?;
    let scope = fingerprint([root])?;
    let identity = fingerprint([path, metadata, objects.as_path()])?;
    Ok((scope, identity))
}

fn read_branches(bytes: &[u8]) -> Result<Vec<Branch>, GitError> {
    let mut branches = Vec::new();
    for row in bytes.split_terminator_byte(b'\n') {
        let mut fields = row.split(|byte| *byte == 0);
        if let (Some(name), Some(sha), Some(b"commit"), Some(b""), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) && let Ok(name) = std::str::from_utf8(name)
            && valid_branch(name)
            && let Ok(sha) = parse_sha(sha)
        {
            branches.push(Branch {
                name: name.to_owned(),
                sha: sha.to_owned(),
                node: false,
            });
        }
    }
    Ok(branches)
}

pub(crate) fn split_paths(bytes: &[u8]) -> Result<Vec<String>, GitError> {
    if !bytes.is_empty() && !bytes.ends_with(&[0]) {
        return Err(GitError::Unverified);
    }
    bytes
        .split_terminator_byte(0)
        .map(|path| String::from_utf8(path.to_vec()).map_err(GitError::from))
        .collect()
}

fn split_byte(bytes: &[u8], delimiter: u8) -> Option<(&[u8], &[u8])> {
    let index = bytes.iter().position(|byte| *byte == delimiter)?;
    Some((&bytes[..index], &bytes[index + 1..]))
}

trait SplitTerminatorByte {
    fn split_terminator_byte(&self, separator: u8) -> impl Iterator<Item = &[u8]>;
}

impl SplitTerminatorByte for [u8] {
    fn split_terminator_byte(&self, separator: u8) -> impl Iterator<Item = &[u8]> {
        self.strip_suffix(&[separator])
            .unwrap_or(self)
            .split(move |byte| *byte == separator)
            .filter(|part| !part.is_empty())
    }
}

pub(crate) fn valid_project_name(name: &str) -> bool {
    name.len() <= 80
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub(crate) fn valid_branch(value: &str) -> bool {
    !value.is_empty()
        && value.encode_utf16().count() <= 240
        && !value.starts_with('-')
        && !value.ends_with('.')
        && !value.contains("..")
        && !value.contains("@{")
        && value != "@"
        && !value.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
        && value
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

pub(crate) fn allowed_ref(reference: &str) -> bool {
    reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/forgecrade/"))
        .is_some_and(valid_branch)
}

pub(crate) fn validate_sha(value: &str) -> Result<(), GitError> {
    if value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(GitError::InvalidInput)
    }
}

fn parse_sha(value: &[u8]) -> Result<&str, GitError> {
    let value = std::str::from_utf8(value).map_err(|_| GitError::Unverified)?;
    validate_sha(value).map_err(|_| GitError::Unverified)?;
    Ok(value)
}

pub(crate) fn validate_relative_path(path: &str) -> Result<(), GitError> {
    if path.is_empty()
        || path.len() > 1024
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| {
            part.is_empty() || part == "." || part == ".." || part.eq_ignore_ascii_case(".git")
        })
    {
        return Err(GitError::InvalidInput);
    }
    Ok(())
}

pub(crate) fn object_sha(kind: ObjectKind, bytes: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("{} {}\0", kind.name(), bytes.len()));
    hash.update(bytes);
    hex(&hash.finalize())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        output.push(char::from(DIGITS[usize::from(byte >> 4)]));
        output.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    output
}

#[derive(Clone, Copy)]
pub(crate) enum ObjectKind {
    Blob,
    Tree,
    Commit,
}

impl ObjectKind {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Blob => "blob",
            Self::Tree => "tree",
            Self::Commit => "commit",
        }
    }
}

pub(crate) struct Commit {
    pub(crate) tree: String,
    pub(crate) parents: Vec<String>,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Mode {
    File,
    Executable,
    Tree,
    Symlink,
    Submodule,
}

pub(crate) struct TreeEntry {
    pub(crate) mode: Mode,
    pub(crate) name: Vec<u8>,
    pub(crate) sha: String,
}

impl TreeEntry {
    pub(crate) fn is_blob(&self) -> bool {
        matches!(self.mode, Mode::File | Mode::Executable)
    }
}

pub(crate) fn default_deadline() -> Instant {
    Instant::now() + TIMEOUT
}
