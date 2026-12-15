use std::fs::{self, Metadata};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::GitError;

pub(crate) fn canonical_dir(path: &Path) -> Result<PathBuf, GitError> {
    if !path.is_absolute()
        || path
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(GitError::InvalidInput);
    }

    let canonical = fs::canonicalize(path)?;
    if !canonical.is_dir() {
        return Err(GitError::Unverified);
    }
    #[cfg(unix)]
    if canonical != path {
        return Err(GitError::Unverified);
    }
    #[cfg(windows)]
    for ancestor in path.ancestors().filter(|path| path.parent().is_some()) {
        reject_link(&fs::symlink_metadata(ancestor)?)?;
    }
    Ok(canonical)
}

#[cfg(windows)]
pub(crate) fn command_path(path: &Path) -> std::ffi::OsString {
    // Git for Windows accepts a normal drive path, including spaces and Unicode.
    // Preserve verifiable canonical UNC/device paths instead of guessing at equivalence.
    use std::path::Prefix;
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && let Prefix::VerbatimDisk(drive) = prefix.kind()
    {
        let mut result = PathBuf::from(format!("{}:\\", char::from(drive)));
        for component in path.components().skip(2) {
            result.push(component);
        }
        return result.into_os_string();
    }
    path.as_os_str().to_owned()
}

#[cfg(not(windows))]
pub(crate) fn command_path(path: &Path) -> std::ffi::OsString {
    path.as_os_str().to_owned()
}

pub(crate) fn reject_link(metadata: &Metadata) -> Result<(), GitError> {
    if metadata.is_symlink() {
        return Err(GitError::Unverified);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(GitError::Unverified);
        }
    }
    Ok(())
}

pub(crate) fn regular(path: &Path, max: u64) -> Result<Metadata, GitError> {
    let metadata = fs::symlink_metadata(path)?;
    reject_link(&metadata)?;
    if !metadata.is_file() || metadata.len() > max {
        return Err(GitError::Unverified);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(GitError::Unverified);
        }
    }
    Ok(metadata)
}

/// Recognize the complete bytes emitted by Git for the Linux Pilot's SHA-1
/// worktree repository. Any other contents go through Git's normal parser.
/// Re-read on each validation and require an unchanged, ordinary config file.
#[cfg(target_os = "linux")]
pub(crate) fn default_worktree_config(path: &Path, before: &Metadata) -> bool {
    use rustix::fs::{Mode, OFlags, open};
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    const DEFAULT: &[u8] = b"[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tlogallrefupdates = true\n";

    fn unchanged(left: &Metadata, right: &Metadata) -> bool {
        left.is_file()
            && right.is_file()
            && left.nlink() == 1
            && right.nlink() == 1
            && left.dev() == right.dev()
            && left.ino() == right.ino()
            && left.len() == right.len()
            && left.mode() == right.mode()
            && left.uid() == right.uid()
            && left.gid() == right.gid()
            && left.mtime() == right.mtime()
            && left.mtime_nsec() == right.mtime_nsec()
            && left.ctime() == right.ctime()
            && left.ctime_nsec() == right.ctime_nsec()
    }

    if before.len() != DEFAULT.len() as u64 {
        return false;
    }
    // A replacement symlink or FIFO between validation and open must never
    // cause a direct read of another object or block the application thread.
    let Ok(descriptor) = open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) else {
        return false;
    };
    let mut file = File::from(descriptor);
    if !file
        .metadata()
        .is_ok_and(|opened| unchanged(before, &opened))
    {
        return false;
    }
    let mut bytes = [0; DEFAULT.len()];
    let mut trailing = [0];
    file.read_exact(&mut bytes).is_ok()
        && bytes == DEFAULT
        && matches!(file.read(&mut trailing), Ok(0))
        && file.metadata().is_ok_and(|after| unchanged(before, &after))
        && regular(path, DEFAULT.len() as u64).is_ok_and(|after| unchanged(before, &after))
}

pub(crate) fn reject_existing(path: &Path) -> Result<(), GitError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(GitError::Unverified),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn fingerprint<'a>(
    paths: impl IntoIterator<Item = &'a Path>,
) -> Result<String, GitError> {
    let mut hash = Sha256::new();
    for path in paths {
        let path = canonical_dir(path)?;
        let text = path.to_str().ok_or(GitError::InvalidInput)?;
        let (device, id) = id(&path)?;
        let legacy_tuple = [text, &device, &id];
        hash.update(serde_json::to_vec(&legacy_tuple).map_err(|_| GitError::Unverified)?);
    }
    Ok(crate::repository::hex(&hash.finalize()))
}

#[cfg(unix)]
fn id(path: &Path) -> Result<(String, String), GitError> {
    use std::os::unix::fs::MetadataExt;

    let metadata = fs::symlink_metadata(path)?;
    Ok((metadata.dev().to_string(), metadata.ino().to_string()))
}

#[cfg(windows)]
fn id(path: &Path) -> Result<(String, String), GitError> {
    match file_id::get_file_id(path)? {
        file_id::FileId::HighRes {
            volume_serial_number,
            file_id,
        } => Ok((volume_serial_number.to_string(), file_id.to_string())),
        file_id::FileId::LowRes {
            volume_serial_number,
            file_index,
        } => Ok((volume_serial_number.to_string(), file_index.to_string())),
        file_id::FileId::Inode { .. } => Err(GitError::Unverified),
    }
}

pub(crate) fn create_dir(path: &Path) -> Result<(), GitError> {
    forgecrade_platform::private_directory().create(path)?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn default_config_probe_refuses_a_replaced_or_shared_file()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("config");
        fs::write(
            &path,
            b"[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tlogallrefupdates = true\n",
        )?;
        let observed = regular(&path, 64 * 1024)?;
        assert!(default_worktree_config(&path, &observed));

        let alternate = temp.path().join("original");
        fs::hard_link(&path, &alternate)?;
        assert!(!default_worktree_config(&path, &observed));
        fs::remove_file(&path)?;
        symlink(&alternate, &path)?;
        assert!(!default_worktree_config(&path, &observed));

        fs::remove_file(&path)?;
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &path,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )?;
        assert!(!default_worktree_config(&path, &observed));
        Ok(())
    }
}
