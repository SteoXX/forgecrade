//! Copy the small, pinned runtime footprint before creating either sandbox.

use std::{
    ffi::OsString,
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[cfg(target_arch = "x86_64")]
#[path = "stock.rs"]
pub(crate) mod stock;
use rustix::fs::{CWD, Dir, Mode, OFlags, openat};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BundleError {
    Cancelled,
    Capacity,
    Contended,
    Unavailable,
    Digest,
    Sidecar,
}

/// A private, digest-checked T3 runtime without any adjacent files from the
/// supplied directory. Keep the handle alive until all consumers exit.
#[must_use]
pub struct VerifiedBundle(tempfile::TempDir);

impl VerifiedBundle {
    /// Stage only the exact executable, resources and modules for Linux T3 0.1.16.
    ///
    /// # Errors
    ///
    /// Fails before launch on cancellation, changed inputs or a mismatched pin.
    pub async fn stage(
        bundle: PathBuf,
        cancel: &CancellationToken,
    ) -> Result<Self, crate::ProviderError> {
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || Self::copy(&bundle, &cancel))
            .await
            .map_err(|_| crate::ProviderError::Unavailable)?
            .map_err(|error| match error {
                BundleError::Cancelled => crate::ProviderError::Cancelled,
                BundleError::Capacity => crate::ProviderError::Storage,
                BundleError::Contended => crate::ProviderError::StagingBusy,
                BundleError::Digest => crate::ProviderError::Protocol,
                BundleError::Unavailable | BundleError::Sidecar => {
                    crate::ProviderError::Unavailable
                }
            })
    }

    /// The private mount source. Never bind the operator-supplied path directly.
    pub fn path(&self) -> PathBuf {
        self.0.path().join("bundle")
    }

    fn copy(bundle: &Path, cancel: &CancellationToken) -> Result<Self, BundleError> {
        check_cancel(cancel)?;
        let origin = directory(bundle).map_err(|_| BundleError::Unavailable)?;
        // Serialize staging across processes without writing to the source.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            check_cancel(cancel)?;
            match origin.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                Err(std::fs::TryLockError::WouldBlock) => return Err(BundleError::Contended),
                Err(_) => return Err(BundleError::Unavailable),
            }
        }
        let private = tempfile::Builder::new()
            .prefix("forgecrade-t3-bundle-")
            // Stage only pinned public binaries here. Keep profile and IPC
            // state separate and ephemeral. Never retry a failed allocation.
            .tempdir_in("/var/tmp")
            .map_err(staging_error)?;
        let bundle_path = private.path().join("bundle");
        forgecrade_platform::private_directory()
            .create(&bundle_path)
            .map_err(staging_error)?;
        for file in PINNED_FILES {
            check_cancel(cancel)?;
            let source =
                pinned_file(&origin, file.relative).map_err(|_| BundleError::Unavailable)?;
            let destination = bundle_path.join(file.relative);
            let parent = destination.parent().ok_or(BundleError::Unavailable)?;
            forgecrade_platform::private_directory()
                .recursive(true)
                .create(parent)
                .map_err(staging_error)?;
            let actual =
                copy_verified(source, &destination, file.length, file.permissions, cancel)?;
            if actual != file.sha256 || destination_len(&destination)? != file.length {
                return Err(BundleError::Digest);
            }
        }

        let modules = File::from(
            openat(&origin, "node_modules", DIR_FLAGS, Mode::empty())
                .map_err(|_| BundleError::Unavailable)?,
        );
        let staged_modules = bundle_path.join("node_modules");
        forgecrade_platform::private_directory()
            .create(&staged_modules)
            .map_err(staging_error)?;
        let mut tree = ModuleTree {
            destination: &staged_modules,
            cancel,
            remaining_entries: 3_600,
            remaining_bytes: 220 * 1024 * 1024,
            digest: Sha256::new(),
        };
        tree.copy_tree(&modules, Path::new(""), 0)?;
        if hex(tree.digest.finalize().into_iter())
            != "daa43d21f05d3e3fb4dea007a197ae5cf2e1ddcca808ed0979a74809d4901846"
        {
            return Err(BundleError::Digest);
        }

        check_cancel(cancel)?;
        Ok(Self(private))
    }
}

/// Both the mount source and its ownership across asynchronous runtime reaping.
pub(crate) struct PreparedFiles(Arc<tempfile::TempDir>);

/// A separately staged app-server image. The private directory lives through
/// child reaping, independently of the outer T3 session.
#[derive(Clone)]
pub(crate) struct AppServerImage(Arc<tempfile::TempDir>);

impl AppServerImage {
    pub(crate) fn path(&self) -> PathBuf {
        self.0.path().join("app-server")
    }
}

struct QualifiedExecutable {
    source: File,
    digest: String,
}

impl QualifiedExecutable {
    fn install(self, root: &Path, cancel: &CancellationToken) -> Result<(), BundleError> {
        let actual = copy_verified(
            self.source,
            &root.join("app-server"),
            128 * 1024 * 1024,
            0o500,
            cancel,
        )?;
        if actual != self.digest {
            return Err(BundleError::Digest);
        }
        Ok(())
    }
}

impl PreparedFiles {
    #[cfg(test)]
    pub(crate) fn without_executable(directory: Arc<tempfile::TempDir>) -> Self {
        Self(directory)
    }

    pub(crate) fn app_server(&self) -> AppServerImage {
        AppServerImage(Arc::clone(&self.0))
    }

    pub(crate) async fn stage(
        bundle: PathBuf,
        sidecar: PathBuf,
        cancel: &CancellationToken,
    ) -> Result<Self, BundleError> {
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || Self::copy(&bundle, &sidecar, &cancel))
            .await
            .map_err(|_| BundleError::Unavailable)?
    }

    fn copy(
        bundle: &Path,
        sidecar: &Path,
        cancel: &CancellationToken,
    ) -> Result<Self, BundleError> {
        let private = VerifiedBundle::copy(bundle, cancel)?.0;
        check_cancel(cancel)?;
        let file_name = sidecar.file_name().ok_or(BundleError::Sidecar)?;
        let parent = sidecar.parent().ok_or(BundleError::Sidecar)?;
        let from = directory(parent).map_err(|_| BundleError::Sidecar)?;
        // Cargo can hard-link its sibling executable in the build output.
        // Never follow symlinks, and always take a new independent copy.
        let source =
            open_component(&from, Path::new(file_name)).map_err(|_| BundleError::Sidecar)?;
        if !source
            .metadata()
            .map_err(|_| BundleError::Sidecar)?
            .is_file()
        {
            return Err(BundleError::Sidecar);
        }
        let digest = copy_verified(
            source,
            &private.path().join("forgecrade-t3-sidecar"),
            128 * 1024 * 1024,
            0o500,
            cancel,
        )
        .map_err(|error| match error {
            BundleError::Cancelled => BundleError::Cancelled,
            BundleError::Capacity => BundleError::Capacity,
            _ => BundleError::Sidecar,
        })?;
        // The only qualified build here is the packaged local substitute.
        // Its independently opened source must match the pinned staging copy.
        QualifiedExecutable {
            source: open_component(&from, Path::new(file_name))
                .map_err(|_| BundleError::Sidecar)?,
            digest,
        }
        .install(private.path(), cancel)?;
        Ok(Self(Arc::new(private)))
    }

    pub(crate) fn bundle_path(&self) -> PathBuf {
        self.0.path().join("bundle")
    }

    pub(crate) fn sidecar_path(&self) -> PathBuf {
        self.0.path().join("forgecrade-t3-sidecar")
    }

    pub(crate) fn ownership(&self) -> Arc<tempfile::TempDir> {
        Arc::clone(&self.0)
    }
}

struct PinnedFile {
    relative: &'static str,
    length: u64,
    sha256: &'static str,
    permissions: u32,
}

const PINNED_FILES: [PinnedFile; 4] = [
    PinnedFile {
        relative: "t3",
        length: 170_626_673,
        sha256: "2b1bf68473172390ea36885fb73cb5ef1c93e1d5f8d6afcfc380ae607a1f3957",
        permissions: 0o500,
    },
    PinnedFile {
        relative: "lib/libatomic.so.1",
        length: 35_120,
        sha256: "9d8a34468e614a71a6427dbabb0ac24eb8cb1e324dc6aa3bf95eb6f59201f000",
        permissions: 0o400,
    },
    PinnedFile {
        relative: "client/index.html",
        length: 23_678,
        sha256: "3a391f2ed19a3661b8813a950f12fe1d08369dd0c2876099ef37c080f7a25f75",
        permissions: 0o400,
    },
    PinnedFile {
        relative: "resource-monitor/linux-x64/t3-resource-monitor",
        length: 698_736,
        sha256: "a77b5069bad89fd67722563645bd8677820f7187bd77d136ac4a0b158feecbf2",
        permissions: 0o500,
    },
];

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn directory(path: &Path) -> Result<File, std::io::Error> {
    let path = std::path::absolute(path)?;
    let mut current = File::from(openat(CWD, "/", DIR_FLAGS, Mode::empty())?);
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => {
                current = File::from(openat(&current, name, DIR_FLAGS, Mode::empty())?);
            }
            _ => return Err(std::io::Error::other("noncanonical directory")),
        }
    }
    Ok(current)
}

fn pinned_file(root: &File, relative: &str) -> Result<File, std::io::Error> {
    let mut components = Path::new(relative).components();
    let Some(Component::Normal(name)) = components.next_back() else {
        return Err(std::io::Error::other("missing file name"));
    };
    let mut parent = root.try_clone()?;
    for component in components {
        let Component::Normal(name) = component else {
            return Err(std::io::Error::other("invalid pin"));
        };
        parent = File::from(openat(&parent, name, DIR_FLAGS, Mode::empty())?);
    }
    regular(&parent, Path::new(name))
}

// The pinned SEA loads bundled native and JavaScript modules. Mirror only that
// bounded tree and require its exact name, content and executable-bit digest.
struct ModuleTree<'a> {
    destination: &'a Path,
    cancel: &'a CancellationToken,
    remaining_entries: usize,
    remaining_bytes: u64,
    digest: Sha256,
}

impl ModuleTree<'_> {
    fn copy_tree(
        &mut self,
        parent: &File,
        relative: &Path,
        depth: usize,
    ) -> Result<(), BundleError> {
        if depth > 16 {
            return Err(BundleError::Digest);
        }
        let mut names = Vec::new();
        for entry in Dir::read_from(parent).map_err(|_| BundleError::Unavailable)? {
            check_cancel(self.cancel)?;
            let entry = entry.map_err(|_| BundleError::Unavailable)?;
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            self.remaining_entries = self
                .remaining_entries
                .checked_sub(1)
                .ok_or(BundleError::Digest)?;
            names.push(OsString::from_vec(name.to_vec()));
        }
        names.sort_unstable();
        for name in names {
            let from =
                open_component(parent, Path::new(&name)).map_err(|_| BundleError::Unavailable)?;
            let info = from.metadata().map_err(|_| BundleError::Unavailable)?;
            let path = relative.join(&name);
            let destination = self.destination.join(&path);
            if info.is_dir() {
                self.digest.update(b"D");
                self.record_path(&path);
                forgecrade_platform::private_directory()
                    .create(&destination)
                    .map_err(staging_error)?;
                self.copy_tree(&from, &path, depth + 1)?;
            } else if info.is_file() && info.nlink() == 1 {
                self.remaining_bytes = self
                    .remaining_bytes
                    .checked_sub(info.len())
                    .ok_or(BundleError::Digest)?;
                let executable = info.permissions().mode() & 0o111 != 0;
                let mode = if executable { 0o500 } else { 0o400 };
                let limit = info.len().min(50 * 1024 * 1024);
                let digest = copy_verified(from, &destination, limit, mode, self.cancel)?;
                self.digest.update(if executable { b"X" } else { b"F" });
                self.record_path(&path);
                self.digest.update(digest.as_bytes());
                self.digest.update(b"\0");
            } else {
                return Err(BundleError::Unavailable);
            }
        }
        Ok(())
    }

    fn record_path(&mut self, path: &Path) {
        self.digest.update(path.as_os_str().as_bytes());
        self.digest.update(b"\0");
    }
}

fn open_component(parent: &File, name: &Path) -> Result<File, std::io::Error> {
    // NONBLOCK avoids waiting for a FIFO between lookup and type validation.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    Ok(File::from(openat(parent, name, flags, Mode::empty())?))
}

fn regular(parent: &File, name: &Path) -> Result<File, std::io::Error> {
    let file = open_component(parent, name)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(std::io::Error::other(
            "expected a regular file with one link",
        ));
    }
    Ok(file)
}

fn staging_error(error: std::io::Error) -> BundleError {
    match error.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            BundleError::Capacity
        }
        _ => BundleError::Unavailable,
    }
}

fn copy_verified(
    mut source: File,
    destination: &Path,
    limit: u64,
    mode: u32,
    cancel: &CancellationToken,
) -> Result<String, BundleError> {
    let original = source.metadata().map_err(|_| BundleError::Unavailable)?;
    if original.len() > limit {
        return Err(BundleError::Digest);
    }
    let mut staged = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(destination)
        .map_err(|_| BundleError::Unavailable)?;
    let mut input_digest = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut count = 0;
    loop {
        check_cancel(cancel)?;
        let read = source
            .read(&mut buffer)
            .map_err(|_| BundleError::Unavailable)?;
        if read == 0 {
            break;
        }
        count += read as u64;
        if count > limit {
            return Err(BundleError::Digest);
        }
        input_digest.update(&buffer[..read]);
        staged.write_all(&buffer[..read]).map_err(staging_error)?;
    }
    if count != original.len()
        || !same_file(
            &original,
            &source.metadata().map_err(|_| BundleError::Unavailable)?,
        )
    {
        return Err(BundleError::Digest);
    }
    staged
        .set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|_| BundleError::Unavailable)?;
    staged.sync_all().map_err(staging_error)?;
    drop(staged);

    let mut verified = File::open(destination)
        .map_err(|_| BundleError::Unavailable)?
        .take(limit + 1);
    let mut staged_digest = Sha256::new();
    loop {
        check_cancel(cancel)?;
        let read = verified
            .read(&mut buffer)
            .map_err(|_| BundleError::Unavailable)?;
        if read == 0 {
            break;
        }
        staged_digest.update(&buffer[..read]);
    }
    let digest = staged_digest.finalize();
    if digest != input_digest.finalize() {
        return Err(BundleError::Digest);
    }
    Ok(hex(digest.into_iter()))
}

fn hex(bytes: impl Iterator<Item = u8>) -> String {
    bytes.map(|byte| format!("{byte:02x}")).collect()
}

fn same_file(before: &Metadata, after: &Metadata) -> bool {
    before.dev() == after.dev()
        && before.ino() == after.ino()
        && before.len() == after.len()
        && before.nlink() == after.nlink()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
}

fn destination_len(path: &Path) -> Result<u64, BundleError> {
    path.metadata()
        .map(|meta| meta.len())
        .map_err(|_| BundleError::Unavailable)
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), BundleError> {
    if cancel.is_cancelled() {
        Err(BundleError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn staged_bytes_survive_substitution_and_inputs_cannot_be_links() {
        let source = tempfile::tempdir().unwrap();
        let staged = tempfile::tempdir().unwrap();
        fs::write(source.path().join("test"), b"original").unwrap();
        let parent = directory(source.path()).unwrap();
        let file = pinned_file(&parent, "test").unwrap();
        let destination = staged.path().join("test");
        copy_verified(file, &destination, 8, 0o400, &CancellationToken::new()).unwrap();

        fs::rename(source.path().join("test"), source.path().join("old")).unwrap();
        fs::write(source.path().join("test"), b"modified").unwrap();
        assert_eq!(fs::read(destination).unwrap(), b"original");

        symlink("old", source.path().join("link")).unwrap();
        fs::hard_link(source.path().join("old"), source.path().join("hard")).unwrap();
        assert!(pinned_file(&parent, "link").is_err());
        assert!(pinned_file(&parent, "hard").is_err());

        symlink(source.path(), staged.path().join("directory")).unwrap();
        assert!(directory(&staged.path().join("directory")).is_err());
        let target = staged.path().join("over-budget");
        assert_eq!(
            copy_verified(
                pinned_file(&parent, "test").unwrap(),
                &target,
                7,
                0o400,
                &CancellationToken::new()
            ),
            Err(BundleError::Digest)
        );
        assert!(!target.exists());
    }
}

#[test]
fn distinguishes_staging_capacity_from_missing_input() {
    use std::io::{Error, ErrorKind};
    for kind in [ErrorKind::QuotaExceeded, ErrorKind::StorageFull] {
        assert_eq!(staging_error(Error::from(kind)), BundleError::Capacity);
    }
    assert_eq!(
        staging_error(Error::from(ErrorKind::NotFound)),
        BundleError::Unavailable
    );
}
