//! Offline SQLite, Git and provider evidence archives for ForgeCrade history.
//!
//! Capture is owned by the application process. It snapshots committed state
//! and reads only derived fixture repositories under the private state root.
//! Restore writes a fresh private directory and never starts a runtime.

#![forbid(unsafe_code)]

mod history;
mod minutes;

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use forgecrade_domain::Digest;
use forgecrade_git::{GitError, Repository, capture_archive_pack, restore_archive_pack};
use forgecrade_invoice::{PlanEvent, validate_history};
use forgecrade_persistence::{Backup, Store, StoreError, restore_snapshot_with_invoice};
use history::{ArchiveRecords, Inventory, derive, records_for_capture};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_MANIFEST: u64 = 65_536;
const MAX_RESTORES: usize = 12;

/// The archive could not be captured or restored safely.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ArchiveError {
    /// Archive metadata or evidence conflicts with its authenticated source.
    #[error("invalid archive evidence: {0}")]
    Invalid(&'static str),
    /// An owner is still writing the source evidence, or its receipt is pending.
    #[error("local archive workspace is busy")]
    Busy,
    /// An I/O error occurred in the private archive directories.
    #[error("archive I/O failed")]
    Io(#[from] io::Error),
    /// A manifest or receipt could not be decoded.
    #[error("archive JSON format is invalid")]
    Json(#[from] serde_json::Error),
    /// SQLite could not supply a validated local journal.
    #[error("archive journal validation failed")]
    Store(#[from] StoreError),
    /// A fixture repository or pack failed verification.
    #[error("archive Git evidence verification failed")]
    Git(#[from] GitError),
}

type Result<T> = std::result::Result<T, ArchiveError>;

/// Details of an archive that passed an independent scratch reconstruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotSummary {
    /// Format version.
    pub version: u8,
    /// SHA-256 of the manifest. Retain this value to restore the known archive.
    pub digest: Digest,
    /// Number of verified fixture repositories in the archive.
    pub repositories: usize,
}

/// Details of a historical restore that never activates a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoreReport {
    /// Format version that was read.
    pub version: u8,
    /// SHA-256 of the authenticated manifest.
    pub digest: Digest,
    /// Name of the new directory within the private restored area.
    pub folder: String,
    /// Registrations present in the copied journal.
    pub projects: usize,
    /// Number of bare fixture repositories in the copy.
    pub repositories: usize,
    /// Number of validated provider receipts.
    pub receipts: usize,
    /// Number of runs that were durably recorded with unresolved evidence.
    pub unresolved: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    version: u8,
    id: Uuid,
    at: u64,
    fingerprint: Digest,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    invoice_database: bool,
    files: Vec<FileReceipt>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileReceipt {
    bytes: u64,
    sha256: Digest,
}

impl Manifest {
    fn verify(&self) -> Result<()> {
        if self.at == 0
            || self.at > 9_007_199_254_740_991
            || !matches!(self.version, 1 | 2)
            || (self.version == 1 && self.invoice_database)
            || !matches!(self.files.len(), 2..=67)
        {
            return Err(ArchiveError::Invalid("manifest version or shape"));
        }
        let fixed = 2 + usize::from(self.invoice_database);
        if self.files.len() < fixed || self.files.len() - fixed > 64 {
            return Err(ArchiveError::Invalid("manifest file count"));
        }
        let mut size = 0u64;
        for receipt in &self.files {
            if receipt.bytes == 0 || receipt.bytes > MAX_BYTES {
                return Err(ArchiveError::Invalid("manifest file size"));
            }
            size = size
                .checked_add(receipt.bytes)
                .ok_or(ArchiveError::Invalid("archive size"))?;
        }
        if size > MAX_BYTES {
            return Err(ArchiveError::Invalid("archive exceeds size limit"));
        }
        if self.version == 2 && self.fingerprint != self.files[0].sha256 {
            return Err(ArchiveError::Invalid("SQLite fingerprint mismatch"));
        }
        Ok(())
    }

    fn name(&self, index: usize) -> String {
        match index {
            0 => "state.sqlite".into(),
            1 => "records.json".into(),
            2 if self.invoice_database => "invoice.sqlite".into(),
            _ => format!(
                "objects-{}.pack",
                index - 2 - usize::from(self.invoice_database)
            ),
        }
    }
}

/// Captures and verifies a content-addressed archive under the owner's private state directory.
///
/// The caller owns the application's state lock. This method additionally locks
/// the archive operation, existing workflow owner and legacy Linux directory
/// locks. It refuses to omit unfinished sidecar receipts waiting to reach SQLite.
pub fn capture(root: &Path, store: &mut Store) -> Result<SnapshotSummary> {
    let root = canonical(root)?;
    forgecrade_platform::require_operational(&root)?;
    refuse_pending_sidecars(&root)?;
    let _archive = exclusive(&root.join(".archive-owner"))?;
    let _legacy = lock_directory(&root)?;
    let _invoice = if present(&root.join("invoice"))? {
        lock_directory(&canonical(&root.join("invoice"))?)?
    } else {
        None
    };
    let _text = if present(&root.join("workflows/.text-owner"))? {
        canonical(&root.join("workflows"))?;
        Some(exclusive(&root.join("workflows/.text-owner"))?)
    } else {
        None
    };
    let _minutes = if present(&root.join("minutes/minutes.lock"))? {
        canonical(&root.join("minutes"))?;
        Some(exclusive(&root.join("minutes/minutes.lock"))?)
    } else {
        None
    };
    refuse_pending_sidecars(&root)?;

    let primary = store.backup_with_invoice::<PlanEvent>(validate_history)?;
    let invoice = if present(&root.join("invoice.sqlite"))? {
        let path = root.join("invoice.sqlite");
        regular(&path, MAX_BYTES)?;
        Some(Store::open(&path)?.backup_with_invoice::<PlanEvent>(validate_history)?)
    } else {
        None
    };
    let scratch = tempfile::Builder::new()
        .prefix("forge-archive-")
        .tempdir_in(&root)?;
    let main_file = primary.restore_with_invoice::<PlanEvent>(scratch.path(), validate_history)?;
    let invoice_file = invoice
        .as_ref()
        .map(|db| db.restore_with_invoice::<PlanEvent>(scratch.path(), validate_history))
        .transpose()?;
    let mut main = Store::open(main_file.path())?;
    let mut invoice_store = invoice_file
        .as_ref()
        .map(|db| Store::open(db.path()))
        .transpose()?;
    let inventory = Inventory::load(&mut main, invoice_store.as_mut())?;
    let mut records = records_for_capture(&root)?;
    let histories = derive(&inventory, &mut records, Some(&root))?;
    let mut files = vec![read_owned_backup(&primary)?, serde_json::to_vec(&records)?];
    if let Some(invoice) = invoice {
        files.push(read_owned_backup(&invoice)?);
    }
    let mut total_bytes = capture_budget(&files)?;
    for history in &histories.repositories {
        let repo = Repository::inspect(&root.join(&history.area).join("repo"))?;
        let pack = capture_archive_pack(&repo, &history.git)?;
        total_bytes = append_size(total_bytes, pack.len())?;
        files.push(pack);
    }
    refuse_pending_sidecars(&root)?;
    let manifest = Manifest {
        version: 2,
        id: Uuid::new_v4(),
        at: u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| ArchiveError::Invalid("clock before epoch"))?
                .as_millis(),
        )
        .map_err(|_| ArchiveError::Invalid("archive timestamp"))?,
        fingerprint: digest(&files[0])?,
        invoice_database: invoice_file.is_some(),
        files: files
            .iter()
            .map(|bytes| file_receipt(bytes))
            .collect::<Result<_>>()?,
    };
    manifest.verify()?;
    let proof = serde_json::to_vec(&manifest)?;
    let id = digest(&proof)?;
    let verify_path = private_dir(scratch.path(), "verify")?;
    materialize(&verify_path, &manifest, &files, None)?;
    let archives = private_dir(&root, "snapshots")?;
    let stage = tempfile::Builder::new()
        .prefix("archive-stage-")
        .tempdir_in(&archives)?;
    for (index, bytes) in files.iter().enumerate() {
        write_new(&stage.path().join(manifest.name(index)), bytes)?;
    }
    write_new(&stage.path().join("manifest.json"), &proof)?;
    sync_dir(stage.path())?;
    let destination = archives.join(id.as_str());
    if present(&destination)? {
        return Err(ArchiveError::Invalid("archive already exists"));
    }
    fs::rename(stage.path(), destination)?;
    sync_dir(&archives)?;
    Ok(SnapshotSummary {
        version: manifest.version,
        digest: id,
        repositories: histories.repositories.len(),
    })
}

/// Reads the requested immutable archive and materializes verified history in a fresh directory.
///
/// The caller supplies the original manifest digest. An optional scope rejects
/// snapshots containing any other root. The live state is never written.
pub fn restore(root: &Path, id: Digest, scope: Option<Digest>) -> Result<RestoreReport> {
    let root = canonical(root)?;
    forgecrade_platform::require_operational(&root)?;
    let _lock = exclusive(&root.join(".archive-owner"))?;
    let archives = canonical(&root.join("snapshots"))?;
    let area = canonical(&archives.join(id.as_str()))?;
    let proof = read_bytes(&area.join("manifest.json"), MAX_MANIFEST)?;
    if digest(&proof)? != id {
        return Err(ArchiveError::Invalid("manifest digest mismatch"));
    }
    let manifest: Manifest = serde_json::from_slice(&proof)?;
    manifest.verify()?;
    let files = manifest
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            let data = read_bytes(&area.join(manifest.name(index)), file.bytes)?;
            if file_receipt(&data)?.sha256 != file.sha256
                || u64::try_from(data.len()).map_err(|_| ArchiveError::Invalid("file size"))?
                    != file.bytes
            {
                return Err(ArchiveError::Invalid("file receipt mismatch"));
            }
            Ok(data)
        })
        .collect::<Result<Vec<_>>>()?;
    let restored = private_dir(&root, "restored")?;
    if fs::read_dir(&restored)?
        .take(MAX_RESTORES)
        .collect::<io::Result<Vec<_>>>()?
        .len()
        >= MAX_RESTORES
    {
        return Err(ArchiveError::Invalid("restore directory limit"));
    }
    let stage = tempfile::Builder::new()
        .prefix("restore-")
        .tempdir_in(&restored)?;
    write_new(&stage.path().join(forgecrade_platform::HISTORY_FENCE), b"1")?;
    sync_dir(stage.path())?;
    sync_dir(&restored)?;
    let counts = materialize(stage.path(), &manifest, &files, scope)?;
    let report = RestoreReport {
        version: manifest.version,
        digest: id,
        folder: stage
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(ArchiveError::Invalid("restore folder name"))?
            .to_owned(),
        projects: counts.projects,
        repositories: counts.repositories,
        receipts: counts.receipts,
        unresolved: counts.unresolved,
    };
    write_new(&stage.path().join("manifest.json"), &proof)?;
    write_new(
        &stage.path().join("HISTORY.json"),
        &serde_json::to_vec(&report)?,
    )?;
    sync_dir(stage.path())?;
    sync_dir(&restored)?;
    let _persisted = stage.keep();
    Ok(report)
}

struct Counts {
    projects: usize,
    repositories: usize,
    receipts: usize,
    unresolved: usize,
}

fn verify_logical_fingerprint(main: &mut Store, version: u8, expected: Digest) -> Result<()> {
    if version == 1 && main.legacy_fingerprint()? != expected.as_str() {
        return Err(ArchiveError::Invalid("legacy logical fingerprint mismatch"));
    }
    Ok(())
}

#[test]
fn rejects_discordant_v1_logical_evidence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(&dir.path().join("synthetic.sqlite"))?;
    let expected = "b69b80c3eb06fa673f9d5b3e0b325308f4a4f8e81cff4fab944ed2cd8274e0bc"
        .parse()
        .unwrap();
    verify_logical_fingerprint(&mut store, 1, expected)?;
    assert!(matches!(
        verify_logical_fingerprint(&mut store, 1, digest(b"another logical snapshot")?),
        Err(ArchiveError::Invalid("legacy logical fingerprint mismatch"))
    ));
    Ok(())
}

fn materialize(
    root: &Path,
    manifest: &Manifest,
    files: &[Vec<u8>],
    scope: Option<Digest>,
) -> Result<Counts> {
    // Received filenames never determine which repositories or refs are restored.
    let [base, records, supplemental @ ..] = files else {
        return Err(ArchiveError::Invalid("files missing"));
    };
    let state = root.join("state.sqlite");
    write_new(&state, base)?;
    write_new(&root.join("records.json"), records)?;
    let main = restore_snapshot_with_invoice::<PlanEvent>(
        &state,
        manifest.files[0].sha256.as_str(),
        root,
        validate_history,
    )?;
    let mut main = Store::open(main.path())?;
    verify_logical_fingerprint(&mut main, manifest.version, manifest.fingerprint)?;
    let (invoice, packs) = if manifest.invoice_database {
        let (bytes, packs) = supplemental
            .split_first()
            .ok_or(ArchiveError::Invalid("invoice copy missing"))?;
        let source = root.join("invoice.sqlite");
        write_new(&source, bytes)?;
        (
            Some(restore_snapshot_with_invoice::<PlanEvent>(
                &source,
                manifest.files[2].sha256.as_str(),
                root,
                validate_history,
            )?),
            packs,
        )
    } else {
        (None, supplemental)
    };
    let mut invoice_store = invoice
        .as_ref()
        .map(|copy| Store::open(copy.path()))
        .transpose()?;
    let inventory = Inventory::load(&mut main, invoice_store.as_mut())?;
    if scope.is_some_and(|scope| inventory.projects.iter().any(|(root, _)| *root != scope)) {
        return Err(ArchiveError::Invalid("archive root scope differs"));
    }
    let mut records: ArchiveRecords = serde_json::from_slice(records)?;
    let history = derive(&inventory, &mut records, None)?;
    if history.repositories.len() != packs.len() {
        return Err(ArchiveError::Invalid(
            "Git pack count does not match the journal",
        ));
    }
    for (repository, pack) in history.repositories.iter().zip(packs) {
        let mut folder = root.to_path_buf();
        for element in repository.area.split('/') {
            folder = private_dir(&folder, element)?;
        }
        restore_archive_pack(&folder.join("repo.git"), &repository.git, pack)?;
    }
    Ok(Counts {
        projects: inventory.projects.len(),
        repositories: history.repositories.len(),
        receipts: records.receipts.len()
            + records.proposals.len()
            + records
                .native_minutes
                .as_ref()
                .map_or(0, minutes::NativeMinutes::receipts),
        unresolved: history.unresolved,
    })
}

pub(crate) fn digest(bytes: &[u8]) -> Result<Digest> {
    use std::fmt::Write as _;
    let mut hash = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hash, "{byte:02x}").map_err(|_| ArchiveError::Invalid("hash"))?;
    }
    hash.parse().map_err(|_| ArchiveError::Invalid("hash"))
}

fn read_owned_backup(backup: &Backup) -> Result<Vec<u8>> {
    // OS temporary locations can have a system alias, such as /var on macOS.
    // Normalize only the parent of this persistence-owned file. Keep the
    // regular-file checks and compare the actual bytes to its snapshot receipt.
    let path = backup.path();
    let parent = path
        .parent()
        .ok_or(ArchiveError::Invalid("backup directory"))?;
    let name = path
        .file_name()
        .ok_or(ArchiveError::Invalid("backup filename"))?;
    let canonical = fs::canonicalize(parent)?.join(name);
    let bytes = read_bytes(&canonical, MAX_BYTES)?;
    let receipt = file_receipt(&bytes)?;
    let expected = backup.summary();
    if receipt.bytes != expected.bytes || receipt.sha256.as_str() != expected.sha256 {
        return Err(ArchiveError::Invalid(
            "owned SQLite backup receipt mismatch",
        ));
    }
    Ok(bytes)
}

fn capture_budget(files: &[Vec<u8>]) -> Result<u64> {
    files
        .iter()
        .try_fold(0, |total, file| append_size(total, file.len()))
}

fn append_size(total: u64, bytes: usize) -> Result<u64> {
    u64::try_from(bytes)
        .ok()
        .and_then(|bytes| total.checked_add(bytes))
        .filter(|sum| *sum <= MAX_BYTES)
        .ok_or(ArchiveError::Invalid("archive exceeds size limit"))
}

fn file_receipt(bytes: &[u8]) -> Result<FileReceipt> {
    Ok(FileReceipt {
        bytes: u64::try_from(bytes.len()).map_err(|_| ArchiveError::Invalid("file size"))?,
        sha256: digest(bytes)?,
    })
}

pub(crate) fn read_bytes(path: &Path, max: u64) -> Result<Vec<u8>> {
    canonical(path.parent().ok_or(ArchiveError::Invalid("file parent"))?)?;
    let observed = regular(path, max)?;
    let input = File::open(path)?;
    if !same_file(&observed, &input.metadata()?) {
        return Err(ArchiveError::Invalid("file identity changed"));
    }
    let mut data = Vec::new();
    input.take(max + 1).read_to_end(&mut data)?;
    if u64::try_from(data.len()).map_err(|_| ArchiveError::Invalid("file size"))? != observed.len()
    {
        return Err(ArchiveError::Invalid("file size changed"));
    }
    Ok(data)
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path, max: u64) -> Result<T> {
    Ok(serde_json::from_slice(&read_bytes(path, max)?)?)
}

pub(crate) fn available_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    max: u64,
) -> Result<Option<T>> {
    present(path)?.then(|| read_json(path, max)).transpose()
}

pub(crate) fn canonical(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if path
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        return Err(ArchiveError::Invalid("untrusted archive directory"));
    }
    let actual = fs::canonicalize(&path)?;
    if !actual.is_dir() {
        return Err(ArchiveError::Invalid("untrusted archive directory"));
    }
    #[cfg(windows)]
    if !path
        .ancestors()
        .all(|p| p.parent().is_none() || fs::symlink_metadata(p).is_ok_and(|meta| !is_link(&meta)))
    {
        return Err(ArchiveError::Invalid("untrusted archive directory"));
    }
    #[cfg(not(windows))]
    if actual != path {
        return Err(ArchiveError::Invalid("untrusted archive directory"));
    }
    Ok(actual)
}

pub(crate) fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_link(&meta) => Err(ArchiveError::Invalid("linked archive path")),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn regular(path: &Path, max: u64) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if is_link(&meta) || !meta.is_file() || meta.len() == 0 || meta.len() > max {
        return Err(ArchiveError::Invalid("file shape"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(ArchiveError::Invalid("hard-linked archive file"));
        }
    }
    Ok(meta)
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.is_symlink() || meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        left.dev() == right.dev() && left.ino() == right.ino()
    }
    #[cfg(not(unix))]
    {
        left.is_file()
            && right.is_file()
            && left.len() == right.len()
            && left.created().ok() == right.created().ok()
    }
}

struct ArchiveLock(File);

impl Drop for ArchiveLock {
    fn drop(&mut self) {
        // Explicit unlock releases the open file description even when another
        // thread has just forked a child that has yet to close CLOEXEC handles.
        let _ = self.0.unlock();
    }
}

fn exclusive(path: &Path) -> Result<ArchiveLock> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    let lock = if present(path)? {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || is_link(&metadata) {
            return Err(ArchiveError::Invalid("archive lock shape"));
        }
        let file = options.open(path)?;
        if !same_file(&metadata, &file.metadata()?) {
            return Err(ArchiveError::Invalid("archive lock changed"));
        }
        file
    } else {
        options.create_new(true).open(path)?
    };
    lock.try_lock().map_err(map_lock)?;
    Ok(ArchiveLock(lock))
}

fn map_lock(error: TryLockError) -> ArchiveError {
    match error {
        TryLockError::WouldBlock => ArchiveError::Busy,
        TryLockError::Error(error) => error.into(),
    }
}

#[cfg(unix)]
fn lock_directory(path: &Path) -> Result<Option<ArchiveLock>> {
    let file = File::open(path)?;
    file.try_lock().map_err(map_lock)?;
    Ok(Some(ArchiveLock(file)))
}

#[cfg(not(unix))]
fn lock_directory(_path: &Path) -> Result<Option<ArchiveLock>> {
    // Legacy Linux directory-based owners are not runnable on this platform.
    Ok(None)
}

fn refuse_pending_sidecars(root: &Path) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name.contains(".sqlite.check-") || name.contains(".sqlite.suggest-") {
            return Err(ArchiveError::Busy);
        }
    }
    Ok(())
}

pub(crate) fn private_dir(parent: &Path, name: &str) -> Result<PathBuf> {
    let dir = parent.join(name);
    match forgecrade_platform::private_directory().create(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    canonical(&dir)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> Result<()> {
    Ok(())
}
