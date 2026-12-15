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
