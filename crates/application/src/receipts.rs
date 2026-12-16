//! Persist a verified external result before retrying only its database acknowledgement.
use super::*;
use std::fs;
use std::path::Path;
use std::time::Duration;

pub(super) fn write<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), AppError> {
    let dir = path.parent().ok_or(AppError::Storage)?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| AppError::Uncertain)?;
    serde_json::to_writer(&mut file, value).map_err(|_| AppError::Uncertain)?;
    file.as_file().sync_all().map_err(|_| AppError::Uncertain)?;
    file.persist_noclobber(path)
        .map_err(|_| AppError::Uncertain)?;
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|_| AppError::Uncertain)?;
    Ok(())
}

pub(super) fn read<T: serde::de::DeserializeOwned>(
    path: &Path,
    max: u64,
) -> Result<Option<T>, AppError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() <= max => {
            let bytes = fs::read(path).map_err(|_| AppError::Storage)?;
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| AppError::Uncertain)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(AppError::Uncertain),
    }
}

pub(super) fn acknowledge(
    store: &mut Store,
    root: Digest,
    path: &Path,
    event: &ProjectAction,
) -> Result<(), AppError> {
    for delay in [0, 25, 50, 100, 200, 400, 500] {
        if delay != 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        match store.append_project_event(root, event, now()?) {
            Ok(_) => return fs::remove_file(path).map_err(|_| AppError::Storage),
            Err(StoreError::Busy) => continue,
            Err(_) => return Err(AppError::Uncertain),
        }
    }
    Err(AppError::Uncertain)
}

/// Resolve one name inside the selected private directory. An operator can put an
/// offline copy of a legacy state directory here without renaming any sidecars.
pub(super) fn database(root: &Path) -> Result<PathBuf, AppError> {
    let legacy = root.join("state.sqlite");
    let native = root.join("forgecrade.sqlite");
    let present = |file: &Path| match fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(AppError::Storage),
    };
    let (active, inactive) = match (present(&legacy)?, present(&native)?) {
        (true, true) => return Err(AppError::Storage),
        (true, false) => (legacy, "forgecrade.sqlite"),
        _ => (native, "state.sqlite"),
    };
    for entry in fs::read_dir(root).map_err(|_| AppError::Storage)? {
        let entry = entry.map_err(|_| AppError::Storage)?;
        if entry
            .file_name()
            .to_string_lossy()
            .strip_prefix(inactive)
            .is_some_and(|suffix| {
                suffix.starts_with(".check-")
                    || suffix.starts_with(".suggest-")
                    || matches!(suffix, "-wal" | "-shm" | "-journal")
            })
        {
            return Err(AppError::Uncertain);
        }
    }
    Ok(active)
}
