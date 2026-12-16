use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::command::{Git, line, output_before};
use crate::identity::canonical_dir;
use crate::repository::{Mode, ObjectKind, validate_sha};
use crate::{GitError, Repository};

const LIMIT: u64 = 4 * 1024 * 1024;
const MAX_TIPS: usize = 128;

/// Whether an historical ref must still exist in the source checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefEvidence {
    /// A direct source ref must name exactly the recorded commit.
    Exact,
    /// The source local branch may have advanced along the recorded history.
    Descendant,
    /// The source was external. Recreate only the historical ref in the copy.
    Historical,
}

/// The recorded reference to be verified and reconstructed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedRef {
    /// Exact saved commit.
    pub commit: String,
    /// Required source-side comparison.
    pub evidence: RefEvidence,
}

/// An uncertain attempt whose exact parent and subject must survive the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldCommit {
    /// Commit observed under the durable attempt reference.
    pub commit: String,
    /// Exact recorded parent.
    pub parent: String,
    /// Expected commit subject identifying the attempt and task.
    pub subject: String,
}

/// A pack scope derived from validated journal evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveHistory {
    /// Exact root of the historical graph to preserve.
    pub base: String,
    /// Initial branch name in the restored bare repository.
    pub branch: String,
    /// Every confirmed or uncertain commit the journal references.
    pub tips: BTreeSet<String>,
    /// Direct refs and expected source requirements.
    pub refs: BTreeMap<String, ArchivedRef>,
    /// Unconfirmed attempts whose provenance must be checked.
    pub held: Vec<HeldCommit>,
    /// Exact role output hashes, indexed by commit and permitted flat path.
    pub outputs: BTreeMap<(String, String), String>,
}

impl ArchiveHistory {
    /// Creates a scope for a pinned base on one known local branch.
    pub fn new(base: String, branch: String) -> Result<Self, GitError> {
        validate_sha(&base)?;
        if !matches!(branch.as_str(), "main" | "pilot-base") {
            return Err(GitError::InvalidInput);
        }
        let mut refs = BTreeMap::new();
        refs.insert(
            format!("refs/heads/{branch}"),
            ArchivedRef {
                commit: base.clone(),
                evidence: RefEvidence::Exact,
            },
        );
        Ok(Self {
            base,
            branch,
            tips: BTreeSet::new(),
            refs,
            held: Vec::new(),
            outputs: BTreeMap::new(),
        })
    }

    fn validate(&self) -> Result<(), GitError> {
        validate_sha(&self.base)?;
        if !matches!(self.branch.as_str(), "main" | "pilot-base")
            || self.tips.len() > MAX_TIPS
            || self.refs.len() > MAX_TIPS
            || self.held.len() > MAX_TIPS
            || self
                .refs
                .get(&format!("refs/heads/{}", self.branch))
                .is_none_or(|reference| reference.commit != self.base)
        {
            return Err(GitError::InvalidInput);
        }
        let tips = self.all_tips();
        if self.outputs.len() > MAX_TIPS * 2
            || self.outputs.iter().any(|((sha, file), hash)| {
                !tips.contains(sha.as_str())
                    || !allowed_file(file.as_bytes())
                    || hash.len() != 64
                    || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return Err(GitError::InvalidInput);
        }
        for tip in &self.tips {
            validate_sha(tip)?;
        }
        for (reference, observed) in &self.refs {
            validate_reference(reference)?;
            validate_sha(&observed.commit)?;
        }
        for held in &self.held {
            validate_sha(&held.commit)?;
            validate_sha(&held.parent)?;
            if held.subject.is_empty()
                || held.subject.len() > 96
                || held
                    .subject
                    .bytes()
                    .any(|b| !b.is_ascii_alphanumeric() && !matches!(b, b' ' | b'-' | b'_'))
            {
                return Err(GitError::InvalidInput);
            }
        }
        Ok(())
    }

    fn all_tips(&self) -> BTreeSet<&str> {
        self.tips
            .iter()
            .map(String::as_str)
            .chain(
                self.refs
                    .values()
                    .map(|reference| reference.commit.as_str()),
            )
            .chain(
                self.held
                    .iter()
                    .flat_map(|held| [held.commit.as_str(), held.parent.as_str()]),
            )
            .collect()
    }
}

/// Reads a confirmed direct attempt ref if it exists. Symbolic refs are rejected.
pub fn read_archive_ref(repo: &Repository, reference: &str) -> Result<Option<String>, GitError> {
    validate_reference(reference)?;
    match repo.exact_ref(reference) {
        Ok(value) => Ok(Some(value)),
        Err(GitError::Missing) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Checks the single exact private ref and reflog attribution of an earlier publication.
pub fn archive_attribution(
    repo: &Repository,
    reference: &str,
    expected: &str,
    message: &str,
) -> Result<bool, GitError> {
    validate_reference(reference)?;
    validate_sha(expected)?;
    if read_archive_ref(repo, reference)?.as_deref() != Some(expected) {
        return Ok(false);
    }
    let deadline = repo.ready()?;
    let log = repo.run(
        ["reflog", "show", "--format=%H %gs", reference],
        &[],
        deadline,
    )?;
    Ok(log == format!("{expected} {message}\n").as_bytes()
        && read_archive_ref(repo, reference)?.as_deref() == Some(expected))
}

/// Captures a bounded Git object pack from an authenticated local fixture repository.
///
/// It hashes the commit, each eligible flat tree, and every blob. History stops
/// at the recorded base. Object and ref checks never use a worktree checkout.
pub fn capture_archive_pack(
    repo: &Repository,
    history: &ArchiveHistory,
) -> Result<Vec<u8>, GitError> {
    history.validate()?;
    repo.require_local()?;
    let deadline = repo.ready()?;
    verify_source_refs(repo, history, deadline)?;
    for ((sha, file), expected) in &history.outputs {
        if crate::repository::hex(&Sha256::digest(repo.read_blob(sha, file)?)) != *expected {
            return Err(GitError::Unverified);
        }
    }
    let tips = history.all_tips();
    let mut objects = BTreeSet::new();
    let mut commits = BTreeSet::new();
    let mut todo: Vec<_> = tips.into_iter().map(str::to_owned).collect();
    while let Some(sha) = todo.pop() {
        if !commits.insert(sha.clone()) {
            continue;
        }
        if commits.len() > MAX_TIPS + 1 {
            return Err(GitError::Limit);
        }
        let commit = repo.commit(&sha, deadline)?;
        let entries = repo.tree(&commit.tree, deadline)?;
        if entries.len() > 16 {
            return Err(GitError::Limit);
        }
        for entry in entries {
            if entry.mode != Mode::File || !allowed_file(&entry.name) {
                return Err(GitError::Unverified);
            }
            repo.object(ObjectKind::Blob, &entry.sha, 256 * 1024, deadline)?;
            objects.insert(entry.sha);
        }
        if sha != history.base {
            if commit.parents.is_empty() {
                return Err(GitError::Unverified);
            }
            todo.extend(commit.parents);
        }
        objects.insert(sha);
        objects.insert(commit.tree);
    }

    for held in &history.held {
        let commit = repo.commit(&held.commit, deadline)?;
        if commit.parents.as_slice() != [held.parent.as_str()] {
            return Err(GitError::Unverified);
        }
        let subject = repo.line(["show", "-s", "--format=%s", &held.commit], deadline)?;
        if subject != held.subject {
            return Err(GitError::Unverified);
        }
    }

    let mut input = objects.into_iter().collect::<Vec<_>>().join("\n");
    input.push('\n');
    let pack = output_before(
        repo.command().args([
            "pack-objects",
            "--stdout",
            "--no-reuse-delta",
            "--threads=1",
        ]),
        input.as_bytes(),
        LIMIT,
        deadline,
    )?;
    verify_source_refs(repo, history, deadline)?;
    repo.revalidate()?;
    check_pack(&pack)?;
    Ok(pack)
}

/// Restores a pack into a new bare repository under a previously allocated scratch directory.
///
/// The caller verifies the archive digest before invoking this operation. This
/// creates only historical references and verifies the entire object database
/// without running checkout rules, hooks, remote operations, or user filters.
pub fn restore_archive_pack(
    destination: &Path,
    history: &ArchiveHistory,
    pack: &[u8],
) -> Result<(), GitError> {
    history.validate()?;
    check_pack(pack)?;
    let parent = destination.parent().ok_or(GitError::InvalidInput)?;
    canonical_dir(parent)?;
    forgecrade_platform::private_directory().create(destination)?;
    let root = canonical_dir(destination)?;
    let git = Git::discover()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let command = |args: &[&str], input: &[u8]| {
        output_before(git.at(&root).args(args), input, LIMIT, deadline)
    };
    command(
        &[
            "init",
            "--quiet",
            "--bare",
            "--template=",
            "-b",
            &history.branch,
            "--object-format=sha1",
        ],
        &[],
    )?;
    command(&["index-pack", "--stdin", "--max-input-size=4194304"], pack)?;
    let raw = command(&["cat-file", "commit", &history.base], &[])?;
    if raw
        .split(|byte| *byte == b'\n')
        .nth(1)
        .is_some_and(|line| line.starts_with(b"parent "))
    {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut shallow = options.open(root.join("shallow"))?;
        writeln!(shallow, "{}", history.base)?;
        shallow.sync_all()?;
    }
    let mut refs = BTreeMap::new();
    for (name, observed) in &history.refs {
        refs.insert(name.clone(), observed.commit.as_str());
    }
    for tip in history.all_tips() {
        refs.insert(format!("refs/forgecrade/history/{tip}"), tip);
    }
    let input: String = refs
        .iter()
        .map(|(name, oid)| format!("create {name} {oid}\n"))
        .collect();
    command(&["update-ref", "--stdin"], input.as_bytes())?;
    command(&["fsck", "--strict", "--full", "--no-dangling"], &[])?;
    for (reference, sha) in &refs {
        let actual = line(command(
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname) %(objecttype) %(symref)",
                reference,
            ],
            &[],
        )?)?;
        if actual != format!("{reference} {sha} commit ") {
            return Err(GitError::Unverified);
        }
    }
    let tips = history.all_tips();
    for tip in &tips {
        command(&["merge-base", "--is-ancestor", &history.base, tip], &[])?;
    }
    let input: String = tips.into_iter().map(|tip| format!("{tip}\n")).collect();
    let chain = command(
        &["rev-list", "--max-count=130", "--stdin"],
        input.as_bytes(),
    )?;
    let commits = String::from_utf8(chain)?;
    if commits.lines().count() > MAX_TIPS + 1 {
        return Err(GitError::Limit);
    }
    for commit in commits.lines() {
        validate_sha(commit)?;
        let tree = command(&["ls-tree", "-z", "-r", "-t", commit], &[])?;
        let mut count = 0;
        for row in tree.split(|&byte| byte == 0).filter(|row| !row.is_empty()) {
            let delimiter = row
                .iter()
                .position(|&byte| byte == b'\t')
                .ok_or(GitError::Unverified)?;
            let (metadata, path) = row.split_at(delimiter);
            let name = &path[1..];
            count += 1;
            if count > 16 || !metadata.starts_with(b"100644 blob ") || !allowed_file(name) {
                return Err(GitError::Unverified);
            }
        }
    }
    for ((sha, file), expected) in &history.outputs {
        let bytes = command(&["cat-file", "blob", &format!("{sha}:{file}")], &[])?;
        if crate::repository::hex(&Sha256::digest(bytes)) != *expected {
            return Err(GitError::Unverified);
        }
    }
    for held in &history.held {
        let evidence = command(&["show", "-s", "--format=%P%n%s", &held.commit], &[])?;
        if evidence != format!("{}\n{}\n", held.parent, held.subject).as_bytes() {
            return Err(GitError::Unverified);
        }
    }
    #[cfg(unix)]
    std::fs::File::open(root)?.sync_all()?;
    Ok(())
}

fn verify_source_refs(
    repo: &Repository,
    history: &ArchiveHistory,
    deadline: Instant,
) -> Result<(), GitError> {
    for (reference, observed) in &history.refs {
        match observed.evidence {
            RefEvidence::Historical => {}
            RefEvidence::Exact => {
                if repo.direct_ref(reference, deadline)? != observed.commit {
                    return Err(GitError::Unverified);
                }
            }
            RefEvidence::Descendant => {
                let current = repo.direct_ref(reference, deadline)?;
                repo.run(
                    ["merge-base", "--is-ancestor", &observed.commit, &current],
                    &[],
                    deadline,
                )?;
            }
        }
    }
    Ok(())
}

fn validate_reference(reference: &str) -> Result<(), GitError> {
    if reference.len() > 200
        || !(reference.starts_with("refs/heads/") || reference.starts_with("refs/forgecrade/"))
        || reference.ends_with('/')
        || reference.contains("..")
        || reference.split('/').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return Err(GitError::InvalidInput);
    }
    Ok(())
}

fn allowed_file(path: &[u8]) -> bool {
    matches!(
        path,
        b"README.md"
            | b"format.mjs"
            | b"format.test.mjs"
            | b"index.mjs"
            | b"index.test.mjs"
            | b"label.mjs"
            | b"label.test.mjs"
            | b"net.txt"
            | b"tax.txt"
            | b"total.txt"
            | b"summary.txt"
            | b"evidence.txt"
    )
}

fn check_pack(pack: &[u8]) -> Result<(), GitError> {
    if pack.len() < 32 || pack.len() > usize::try_from(LIMIT).map_err(|_| GitError::Limit)? {
        return Err(GitError::Limit);
    }
    let expected = pack.get(..4) == Some(b"PACK");
    let version = u32::from_be_bytes(pack[4..8].try_into().map_err(|_| GitError::Unverified)?);
    let count = u32::from_be_bytes(pack[8..12].try_into().map_err(|_| GitError::Unverified)?);
    if !expected || !matches!(version, 2 | 3) || !(1..=2322).contains(&count) {
        return Err(GitError::Unverified);
    }
    Ok(())
}
