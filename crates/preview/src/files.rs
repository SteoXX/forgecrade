//! Filesystem boundaries for confirmed local inputs and state.

use std::{
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

use serde::de::DeserializeOwned;

use crate::{Digest, Refusal, Result, canonical};

const MAX_INPUT_BYTES: usize = 262_144;

fn open_regular(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;

        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;

        // FILE_FLAG_OPEN_REPARSE_POINT opens the link itself when the last
        // component becomes a reparse point during the open.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    if file
        .metadata()
        .is_ok_and(|metadata| regular_file(&metadata))
    {
        Ok(file)
    } else {
        Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "expected regular file",
        ))
    }
}

fn regular_file(metadata: &Metadata) -> bool {
    metadata.is_file() && !is_reparse_point(metadata)
}

fn is_reparse_point(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;

        metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<(T, Digest)> {
    let file = open_regular(path).map_err(|_| Refusal::InvalidInput)?;
    let mut bytes = Vec::new();
    file.take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::InvalidInput)?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(Refusal::InvalidInput);
    }
    let parsed = canonical::decode(&bytes).map_err(|_| Refusal::InvalidInput)?;
    Ok((parsed, Digest::from_bytes(bytes)))
}

pub(crate) fn directory(path: &Path, unavailable: Refusal) -> Result<PathBuf> {
    let absolute = std::path::absolute(path).map_err(|_| unavailable)?;
    if !absolute.is_dir() {
        return Err(unavailable);
    }

    // Reject redirects at every component. Canonicalization alone would accept
    // an operator selection that points into a different repository or state area.
    for entry in absolute.ancestors() {
        if !fs::symlink_metadata(entry)
            .is_ok_and(|metadata| metadata.is_dir() && !is_reparse_point(&metadata))
        {
            return Err(unavailable);
        }
    }
    fs::canonicalize(absolute).map_err(|_| unavailable)
}

pub(crate) fn journal_file(state: &Path, projects: Option<&Path>, create: bool) -> Result<PathBuf> {
    let absolute = std::path::absolute(state).map_err(|_| Refusal::InvalidInput)?;
    let state_parent = absolute.parent().ok_or(Refusal::InvalidInput)?;
    let state_name = absolute.file_name().ok_or(Refusal::InvalidInput)?;
    let parent = match directory(state_parent, Refusal::InvalidInput) {
        Ok(parent) => parent,
        Err(_) if !create && !state_parent.exists() => return Err(Refusal::UnknownPreview),
        Err(error) => return Err(error),
    };
    let private = parent.join(state_name);
    if let Some(projects) = projects {
        let root = directory(projects, Refusal::RepositoryUnavailable)?;
        if private.starts_with(&root) {
            return Err(Refusal::InvalidInput);
        }
    }

    if create {
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;

            builder.mode(0o700);
        }
        match builder.create(&private) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err(Refusal::InvalidInput),
        }
    } else if fs::symlink_metadata(&private).is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        return Err(Refusal::UnknownPreview);
    }

    let state = directory(&private, Refusal::InvalidInput)?;
    for filename in [
        "preview.sqlite",
        "preview.sqlite-wal",
        "preview.sqlite-shm",
        "preview.sqlite-journal",
    ] {
        let file = state.join(filename);
        match fs::symlink_metadata(&file) {
            Ok(metadata) if regular_file(&metadata) && one_link(&file, &metadata) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if filename == "preview.sqlite" {
                    if !create {
                        return Err(Refusal::UnknownPreview);
                    }
                    create_private_file(&file)?;
                }
            }
            _ => return Err(Refusal::InvalidInput),
        }
    }

    Ok(state.join("preview.sqlite"))
}

fn create_private_file(path: &Path) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;

        options.mode(0o600);
    }
    match options.open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path).map_err(|_| Refusal::InvalidInput)?;
            if regular_file(&metadata) && one_link(path, &metadata) {
                Ok(())
            } else {
                Err(Refusal::InvalidInput)
            }
        }
        Err(_) => Err(Refusal::InvalidInput),
    }
}

#[cfg(unix)]
fn one_link(_: &Path, info: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    info.nlink() == 1
}

#[cfg(windows)]
fn one_link(file: &Path, _: &Metadata) -> bool {
    open_regular(file)
        .and_then(|file| winapi_util::file::information(&file))
        .is_ok_and(|info| info.number_of_links() == 1)
}

#[cfg(not(any(unix, windows)))]
fn one_link(_: &Path, _: &Metadata) -> bool {
    false
}
