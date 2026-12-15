use std::fs::File;
use std::path::Path;
use std::time::Duration;

use forgecrade_preview::Refusal;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::{File, TryLockError, metadata};
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    use forgecrade_preview::Refusal;
    use rustix::fs::{Mode, OFlags, open};

    pub(super) fn uid() -> Result<u32, Refusal> {
        metadata("/proc/self")
            .map(|meta| meta.uid())
            .map_err(|_| Refusal::ExecutionUnavailable)
    }

    pub(super) fn host_lock() -> Result<File, Refusal> {
        let uid = uid()?;
        let path = format!("/tmp/forgecrade-m17-qa-{uid}.lock");
        let io = open(
            &path,
            OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map(File::from)
        .map_err(|_| Refusal::ExecutionUnavailable)?;
        let metadata = io.metadata().map_err(|_| Refusal::ExecutionUnavailable)?;
        if !metadata.is_file()
            || metadata.uid() != uid
            || metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
        {
            return Err(Refusal::ExecutionUnavailable);
        }
        Ok(io)
    }

    pub(super) fn acquire_owner(state: &Path) -> Result<Option<File>, Refusal> {
        if state.canonicalize().map_err(|_| Refusal::InvalidInput)? != state {
            return Err(Refusal::InvalidInput);
        }
        let fd = open(
            state,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(|_| Refusal::ExecutionUnavailable)?;
        let owner = fd.metadata().map_err(|_| Refusal::ExecutionUnavailable)?;
        if owner.uid() != uid()? || owner.mode() & 0o077 != 0 {
            return Err(Refusal::ExecutionUnavailable);
        }
        match fd.try_lock() {
            Ok(()) => Ok(Some(fd)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(lock_failure(error)),
        }
    }

    fn lock_failure(error: io::Error) -> Refusal {
        if error.kind() == io::ErrorKind::PermissionDenied {
            Refusal::ExecutionUnavailable
        } else {
            Refusal::ExecutionBusy
        }
    }
}

pub(crate) fn uid() -> Result<u32, Refusal> {
    #[cfg(target_os = "linux")]
    return linux::uid();

    #[cfg(not(target_os = "linux"))]
    Err(Refusal::ExecutionUnavailable)
}

async fn filesystem<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| Refusal::ExecutionUnavailable)?
}

pub(crate) async fn acquire_owner(state: &Path) -> Result<Option<File>, Refusal> {
    let state = state.to_owned();
    filesystem(move || acquire_sync(&state)).await
}
fn acquire_sync(state: &Path) -> Result<Option<File>, Refusal> {
    #[cfg(target_os = "linux")]
    return linux::acquire_owner(state);

    #[cfg(not(target_os = "linux"))]
    {
        let _ = state;
        Err(Refusal::ExecutionUnavailable)
    }
}

pub(crate) async fn host_qa(cancel: &CancellationToken) -> Result<File, Refusal> {
    #[cfg(target_os = "linux")]
    {
        let mut file = filesystem(linux::host_lock).await?;
        loop {
            if cancel.is_cancelled() {
                return Err(Refusal::ExecutionUnavailable);
            }
            let (returned, result) = filesystem(move || {
                let result = file.try_lock();
                Ok((file, result))
            })
            .await?;
            file = returned;
            match result {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    tokio::select! {
                        () = cancel.cancelled() => return Err(Refusal::ExecutionUnavailable),
                        () = tokio::time::sleep(Duration::from_millis(50)) => {},
                    }
                }
                Err(std::fs::TryLockError::Error(_)) => return Err(Refusal::ExecutionUnavailable),
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = cancel;
        let _ = Duration::ZERO;
        Err(Refusal::ExecutionUnavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn delayed_owner_io_leaves_the_timer_runnable() {
        let (ready, waiting) = tokio::sync::oneshot::channel();
        let (release, latch) = std::sync::mpsc::channel();
        let operation = tokio::spawn(filesystem(move || {
            let _ = ready.send(());
            latch
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| Refusal::ExecutionUnavailable)
        }));
        assert!(waiting.await.is_ok());
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(release.send(()).is_ok());
        assert!(matches!(operation.await, Ok(Ok(()))));
    }
}
