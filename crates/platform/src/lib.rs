//! Native locations, single-instance ownership, and durable window preferences.
#![forbid(unsafe_code)]

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Private, machine-local state, deliberately separate from a checkout or legacy data.
pub fn data_root() -> io::Result<PathBuf> {
    if let Some(root) = std::env::var_os("FORGECRADE_DATA_DIR") {
        return explicit_root(PathBuf::from(root));
    }
    ProjectDirs::from("io", "ForgeCrade", "ForgeCrade")
        .map(|dirs| dirs.data_local_dir().join("state"))
        .ok_or_else(|| io::Error::other("missing user data directory"))
}

fn explicit_root(root: PathBuf) -> io::Result<PathBuf> {
    prepare(&root)?;
    Ok(root)
}

/// Provide an isolated writable profile for WebView2 and WebKitGTK.
pub fn webview_directory() -> io::Result<PathBuf> {
    let root = data_root()?;
    prepare(&root)?;
    let path = root.join("webview");
    prepare(&path)?;
    Ok(path)
}

/// Create a directory builder with owner-only access on Unix.
/// On Windows the new directory inherits the ACL of its private parent.
/// Callers still validate any existing path before trusting its contents.
pub fn private_directory() -> fs::DirBuilder {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    }
    #[cfg(not(unix))]
    fs::DirBuilder::new()
}

/// Durable fence installed before any archived entry is materialized.
pub const HISTORY_FENCE: &str = ".forgecrade-history";

/// A restored workspace can never acquire operational authority.
#[derive(Debug)]
pub struct HistoricalState;
impl std::fmt::Display for HistoricalState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Historical state is read only")
    }
}
impl std::error::Error for HistoricalState {}

/// Reject completed legacy restores and interrupted copies before opening locks.
pub fn require_operational(root: &Path) -> io::Result<()> {
    for name in [HISTORY_FENCE, "HISTORY.json"] {
        match fs::symlink_metadata(root.join(name)) {
            Ok(_) => return Err(io::Error::other(HistoricalState)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn prepare(root: &Path) -> io::Result<()> {
    require_operational(root)?;
    if !root.is_absolute() {
        return Err(io::Error::other(
            "expected an absolute application directory",
        ));
    }
    private_directory().recursive(true).create(root)?;
    validate_state_directory(root)
}

/// Validate an existing application directory without acquiring a writer lease.
pub fn validate_state_directory(root: &Path) -> io::Result<()> {
    if !root.is_absolute() {
        return Err(io::Error::other(
            "expected an absolute application directory",
        ));
    }
    require_operational(root)?;
    let meta = fs::symlink_metadata(root)?;
    if !meta.is_dir() {
        return Err(io::Error::other("invalid application directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other("application directory must be private"));
        }
    }
    Ok(())
}

/// Short-lived exclusive file ownership for operations confined to this process.
///
/// A concurrent fork can retain an open file description until exec. Explicit
/// unlock releases the lease when the last application guard goes away. Use a
/// different lifetime mechanism when a child must independently retain ownership.
#[derive(Debug)]
#[must_use = "dropping the lease releases its lock"]
pub struct FileLease(File);

impl FileLease {
    /// Share the control lane with SQLite writers or exclude them for maintenance.
    pub fn invoice_controls(root: &Path, exclusive: bool) -> io::Result<Self> {
        validate_state_directory(root)?;
        let path = root.join("invoice-controls.lock");
        if path.is_symlink() {
            return Err(io::Error::other("invalid control lease"));
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        if exclusive {
            file.try_lock().map_err(io::Error::from)?;
        } else {
            file.try_lock_shared().map_err(io::Error::from)?;
        }
        Ok(Self(file))
    }

    /// Acquire immediately or report contention without waiting.
    pub fn acquire(file: File) -> Result<Self, fs::TryLockError> {
        file.try_lock()?;
        Ok(Self(file))
    }
}

impl Drop for FileLease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Keeps the exclusive OS file lock until the last background operation is finished.
#[derive(Debug)]
pub struct Instance {
    lock: File,
    root: PathBuf,
}

impl Instance {
    /// Acquire before opening journals or reconciling reservations.
    pub fn acquire(root: &Path) -> io::Result<Self> {
        prepare(root)?;
        let root = root.canonicalize()?;
        let path = root.join("desktop.lock");
        if path.is_symlink() {
            return Err(io::Error::other("invalid instance lock"));
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        lock.try_lock().map_err(io::Error::from)?;
        Ok(Self { lock, root })
    }

    /// The private application state directory.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // A concurrent fork may retain the file description until exec.
        // Release ownership immediately so restart does not race that child.
        let _ = self.lock.unlock();
    }
}

/// Logical pixels keep the window usable across scale factors.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    /// Logical window width.
    pub width: f64,
    /// Logical window height.
    pub height: f64,
    /// Dark appearance.
    pub dark: bool,
    /// Compact dashboard rows.
    pub compact: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            width: 1280.0,
            height: 820.0,
            dark: true,
            compact: false,
        }
    }
}

impl Preferences {
    fn valid(&self) -> bool {
        (480.0..=7680.0).contains(&self.width) && (320.0..=4320.0).contains(&self.height)
    }

    /// Invalid or missing settings restore safe defaults.
    pub fn load() -> Self {
        data_root()
            .and_then(|root| Self::read(&root))
            .unwrap_or_default()
    }

    fn read(root: &Path) -> io::Result<Self> {
        let path = root.join("window-v1.json");
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.len() > 4096 {
            return Err(io::Error::other("invalid settings file"));
        }
        let value: Self = serde_json::from_reader(File::open(path)?)?;
        if !value.valid() {
            return Err(io::Error::other("invalid dimensions"));
        }
        Ok(value)
    }

    /// Persist only display settings. Never store repository or provider data here.
    pub fn save(&self) -> io::Result<()> {
        self.write(&data_root()?)
    }

    fn write(&self, root: &Path) -> io::Result<()> {
        if !self.valid() {
            return Err(io::Error::other("invalid dimensions"));
        }
        prepare(root)?;
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut file, self)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(root.join("window-v1.json"))?;
        #[cfg(unix)]
        File::open(root)?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_requires_an_absolute_private_directory() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Città di prova");
        assert!(explicit_root("relative".into()).is_err());
        assert_eq!(explicit_root(root.clone())?, root);
        let file = root.join("file");
        File::create(&file)?;
        assert!(explicit_root(file).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
            assert!(explicit_root(root).is_err());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn released_lease_is_not_extended_by_a_duplicate_descriptor() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("lease");
        let file = File::create_new(&path)?;
        let inherited = file.try_clone()?;
        let lease = FileLease::acquire(file).map_err(io::Error::from)?;
        let next = OpenOptions::new().read(true).write(true).open(path)?;
        assert!(matches!(next.try_lock(), Err(fs::TryLockError::WouldBlock)));
        drop(lease);
        let _new_owner = FileLease::acquire(next).map_err(io::Error::from)?;
        drop(inherited);
        Ok(())
    }

    #[test]
    fn exclusive_owner_released_by_drop() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Città di prova");
        let owner = Instance::acquire(&root)?;
        assert!(Instance::acquire(&root).is_err());
        drop(owner);
        Instance::acquire(&root)?;
        Ok(())
    }

    #[test]
    fn private_atomic_settings_survive_invalid_update() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("storage");
        let prefs = Preferences {
            dark: false,
            ..Default::default()
        };
        prefs.write(&root)?;
        assert!(
            Preferences {
                width: f64::NAN,
                ..prefs
            }
            .write(&root)
            .is_err()
        );
        assert_eq!(Preferences::read(&root)?, prefs);
        fs::write(root.join("window-v1.json"), "{}")?;
        assert!(Preferences::read(&root).is_err());
        Ok(())
    }
}
