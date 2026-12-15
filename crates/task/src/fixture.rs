use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use forgecrade_domain::Sha;
use forgecrade_git::{IsolatedRepository, Repository};
use forgecrade_persistence::TaskBinding;
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, tempfile};
use uuid::Uuid;

use crate::{Result, TaskError};

const SEED: &[u8] = b"Synthetic project for Forgecrade.\n";
const EVIDENCE: &[u8] = "forgecrade · synthetic M2 fixture\n".as_bytes();
const IDENTITY: &str = "atlas-toy";
const PREFIX: &str = "factory-m2-task-";
const BRANCH: &str = "factory/m2/task";
const CAPTURE_BYTES: u64 = 65_536;
const GIT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    pub(crate) sha: Sha,
    pub(crate) binding: TaskBinding,
}

pub(crate) struct FixtureLock(File);

impl Drop for FixtureLock {
    fn drop(&mut self) {
        // Release ownership even if a concurrent process spawn briefly inherited
        // this open file description before close-on-exec.
        let _ = self.0.unlock();
    }
}

pub(crate) struct Fixture<'a> {
    root: &'a Path,
}

impl<'a> Fixture<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self { root }
    }

    pub(crate) fn require_supported() -> Result<()> {
        git_executable().map(|_| ())
    }

    pub(crate) fn lock(&self) -> Result<FixtureLock> {
        Self::require_supported()?;
        ensure_fixture_root(self.root)?;
        let path = self.root.join("task.lock");
        let file = match create_file().open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let previous = fs::symlink_metadata(&path)?;
                regular(&previous, 0)?;
                let file = OpenOptions::new().read(true).write(true).open(&path)?;
                verify_file(&file, &path, &previous, 0)?;
                file
            }
            Err(error) => return Err(error.into()),
        };
        file.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => TaskError::Busy,
            std::fs::TryLockError::Error(error) => TaskError::Io(error),
        })?;
        let lock = FixtureLock(file);
        canonical_directory(self.root)?;
        Ok(lock)
    }

    pub(crate) fn provision(&self) -> Result<Sha> {
        Self::require_supported()?;
        ensure_fixture_root(self.root)?;
        let path = self.root.join("repo");
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let repo = IsolatedRepository::create(&path)?;
                repo.seed_as(
                    &[("README.md", SEED)],
                    "seed",
                    "Fixture",
                    "fixture@example.invalid",
                )?;
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        let repo = self.open()?;
        let sha = repo.head("main")?.parse().map_err(|_| TaskError::Command)?;
        self.assert_ready(sha)?;
        Ok(sha)
    }

    pub(crate) fn assert_ready(&self, sha: Sha) -> Result<()> {
        let repo = self.original(sha)?;
        verify_worktrees(&repo, sha, None)
    }

    pub(crate) fn submit(&self, sha: Sha) -> Result<()> {
        let repo = self.original(sha)?;
        verify_worktrees(&repo, sha, None)?;
        let worktree = format!("{PREFIX}{}", Uuid::new_v4().simple());
        let trees = self.prepare_trees()?;
        let path = trees.join(&worktree);
        absent(&path)?;
        absent(&self.root.join("receipt.json"))?;
        let path_arg = path.as_os_str();
        git(
            repo.path(),
            &repo.path().join(".git"),
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-q"),
                OsStr::new("-b"),
                OsStr::new(BRANCH),
                path_arg,
                OsStr::new(sha.as_str()),
            ],
            0,
        )?;
        let tree = self.verify_tree(sha, &worktree, false)?;
        let mut file = create_file().open(tree.join("evidence.txt"))?;
        file.write_all(EVIDENCE)?;
        file.sync_all()?;
        File::open(&tree)?.sync_all()?;
        self.verify_tree(sha, &worktree, true)?;

        let receipt = Receipt {
            sha,
            binding: TaskBinding {
                thread_id: format!("mcp:{}", Uuid::new_v4()),
                runtime_run_id: Uuid::new_v4().to_string(),
                runtime_project: IDENTITY.to_owned(),
                worktree,
            },
        };
        let mut staging = NamedTempFile::new_in(self.root)?;
        serde_json::to_writer(&mut staging, &receipt)?;
        staging.as_file().sync_all()?;
        staging
            .persist_noclobber(self.root.join("receipt.json"))
            .map_err(|error| error.error)?;
        File::open(self.root)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn inspect(&self, sha: Sha) -> Result<Receipt> {
        Self::require_supported()?;
        canonical_directory(self.root)?;
        let receipt = read_regular(&self.root.join("receipt.json"), 4096)?;
        let receipt: Receipt = serde_json::from_slice(&receipt)?;
        let binding = &receipt.binding;
        let thread = binding
            .thread_id
            .strip_prefix("mcp:")
            .and_then(|id| Uuid::try_parse(id).ok());
        if receipt.sha != sha
            || binding.runtime_project != IDENTITY
            || thread.is_none_or(|id| binding.thread_id != format!("mcp:{id}"))
            || !valid_runtime_run(&binding.runtime_run_id)
            || !valid_name(&binding.worktree)
        {
            return Err(TaskError::Command);
        }
        Ok(receipt)
    }

    pub(crate) fn test(&self, sha: Sha, binding: &TaskBinding) -> Result<()> {
        let tree = self.verify_tree(sha, &binding.worktree, true)?;
        equal_bytes(&tree.join("evidence.txt"), EVIDENCE)
    }

    pub(crate) fn confirm_diff(&self, sha: Sha, binding: &TaskBinding) -> Result<String> {
        let before = self.inspect(sha)?;
        if before.binding != *binding {
            return Err(TaskError::Command);
        }
        let tree = self.verify_tree(sha, &binding.worktree, true)?;
        equal_bytes(&tree.join("evidence.txt"), EVIDENCE)?;
        let metadata = self
            .root
            .join("repo/.git/worktrees")
            .join(&binding.worktree);
        let diff = git(
            &tree,
            &metadata,
            [
                "diff",
                "--no-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--full-index",
                "--",
                "/dev/null",
                "evidence.txt",
            ],
            1,
        )?;
        self.verify_tree(sha, &binding.worktree, true)?;
        equal_bytes(&tree.join("evidence.txt"), EVIDENCE)?;
        if self.inspect(sha)? != before {
            return Err(TaskError::Command);
        }
        String::from_utf8(diff).map_err(|_| TaskError::Command)
    }

    fn open(&self) -> Result<Repository> {
        canonical_directory(self.root)?;
        let repo = Repository::inspect(&self.root.join("repo"))?;
        repo.require_local()?;
        // Only the default Git initialization config used by this fixture.
        // No filter, executable hook or custom fsmonitor may be reached.
        let metadata = repo.path().join(".git");
        let config = git(
            repo.path(),
            &metadata,
            ["config", "--local", "--no-includes", "--null", "--list"],
            0,
        )?;
        for entry in config.split(|b| *b == 0).filter(|line| !line.is_empty()) {
            let line = std::str::from_utf8(entry).map_err(|_| TaskError::Command)?;
            let Some((key, value)) = line.split_once('\n') else {
                return Err(TaskError::Command);
            };
            let allowed = match key {
                "core.repositoryformatversion" => value == "0",
                "core.bare" => value == "false",
                "core.filemode"
                | "core.logallrefupdates"
                | "core.ignorecase"
                | "core.precomposeunicode"
                | "core.symlinks" => matches!(value, "true" | "false"),
                _ => false,
            };
            if !allowed {
                return Err(TaskError::Command);
            }
        }
        Ok(repo)
    }

    fn original(&self, sha: Sha) -> Result<Repository> {
        let repo = self.open()?;
        let metadata = repo.path().join(".git");
        equal_bytes(&metadata.join("HEAD"), b"ref: refs/heads/main\n")?;
        if repo.head("main")? != sha.as_str()
            || repo.read_flat(sha.as_str(), &["README.md"])? != [SEED]
            || !status(repo.path(), &metadata)?.is_empty()
        {
            return Err(TaskError::Command);
        }
        exact_entries(repo.path(), &[".git", "README.md"])?;
        equal_bytes(&repo.path().join("README.md"), SEED)?;
        repo.revalidate()?;
        Ok(repo)
    }

    fn prepare_trees(&self) -> Result<PathBuf> {
        let mut path = self.root.to_owned();
        for child in ["state", "worktrees", "repo"] {
            path.push(child);
            ensure_directory(&path)?;
        }
        Ok(path)
    }

    fn verify_tree(&self, sha: Sha, name: &str, with_evidence: bool) -> Result<PathBuf> {
        if !valid_name(name) {
            return Err(TaskError::Command);
        }
        let repo = self.original(sha)?;
        let tree = self.root.join("state/worktrees/repo").join(name);
        let metadata = repo.path().join(".git/worktrees").join(name);
        canonical_directory(&tree)?;
        canonical_directory(&metadata)?;
        verify_worktrees(&repo, sha, Some(&tree))?;
        let tree_git = tree.join(".git");
        link_record(&tree_git, "gitdir: ", &metadata)?;
        link_record(&metadata.join("gitdir"), "", &tree_git)?;
        equal_bytes(&metadata.join("commondir"), b"../..\n")?;
        equal_bytes(&metadata.join("HEAD"), b"ref: refs/heads/factory/m2/task\n")?;
        regular(
            &fs::symlink_metadata(metadata.join("index"))?,
            CAPTURE_BYTES,
        )?;
        if repo.head(BRANCH)? != sha.as_str() {
            return Err(TaskError::Command);
        }
        equal_bytes(&tree.join("README.md"), SEED)?;
        if with_evidence {
            exact_entries(&tree, &[".git", "README.md", "evidence.txt"])?;
            let info = fs::symlink_metadata(tree.join("evidence.txt"))?;
            regular(&info, 256)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if info.permissions().mode() & 0o111 != 0 {
                    return Err(TaskError::Command);
                }
            }
            if status(&tree, &metadata)? != b"?? evidence.txt\0" {
                return Err(TaskError::Command);
            }
        } else {
            exact_entries(&tree, &[".git", "README.md"])?;
            if !status(&tree, &metadata)?.is_empty() {
                return Err(TaskError::Command);
            }
        }
        repo.revalidate()?;
        Ok(tree)
    }
}

fn verify_worktrees(repo: &Repository, sha: Sha, tree: Option<&Path>) -> Result<()> {
    let path = repo.path().to_str().ok_or(TaskError::Command)?;
    let mut expected = format!("worktree {path}\0HEAD {sha}\0branch refs/heads/main\0\0");
    if let Some(tree) = tree {
        let tree = tree.to_str().ok_or(TaskError::Command)?;
        use std::fmt::Write as _;
        write!(
            &mut expected,
            "worktree {tree}\0HEAD {sha}\0branch refs/heads/{BRANCH}\0\0"
        )
        .map_err(|_| TaskError::Command)?;
    }
    let output = git(
        repo.path(),
        &repo.path().join(".git"),
        ["worktree", "list", "--porcelain", "-z"],
        0,
    )?;
    if output != expected.as_bytes() {
        return Err(TaskError::Command);
    }
    Ok(())
}

fn status(worktree: &Path, metadata: &Path) -> Result<Vec<u8>> {
    git(
        worktree,
        metadata,
        [
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored",
        ],
        0,
    )
}

fn link_record(file: &Path, prefix: &str, target: &Path) -> Result<()> {
    let target = target.to_str().ok_or(TaskError::Command)?;
    equal_bytes(file, format!("{prefix}{target}\n").as_bytes())
}

fn valid_name(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(|suffix| {
        (1..=64).contains(&suffix.len())
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
}

fn valid_runtime_run(id: &str) -> bool {
    let bytes = id.as_bytes();
    if !(1..=128).contains(&bytes.len()) || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    let mut cursor = 1;
    while let Some(&next) = bytes.get(cursor) {
        if next == b'%' {
            let Some(escape) = bytes.get(cursor + 1..cursor + 3) else {
                return false;
            };
            if !escape.iter().all(u8::is_ascii_hexdigit) {
                return false;
            }
            cursor += 3;
        } else if next.is_ascii_alphanumeric() || matches!(next, b'.' | b'_' | b':' | b'-') {
            cursor += 1;
        } else {
            return false;
        }
    }
    true
}

fn absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err(TaskError::Command),
    }
}

fn exact_entries(path: &Path, names: &[&str]) -> Result<()> {
    let mut count = 0;
    for entry in fs::read_dir(path)? {
        let name = entry?.file_name();
        if !names.iter().any(|allowed| name == *allowed) {
            return Err(TaskError::Command);
        }
        count += 1;
    }
    if count != names.len() {
        return Err(TaskError::Command);
    }
    Ok(())
}

fn ensure_fixture_root(path: &Path) -> Result<()> {
    ensure_directory(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(path)?.permissions().mode() & 0o077 != 0 {
            return Err(TaskError::Command);
        }
    }
    Ok(())
}

fn ensure_directory(path: &Path) -> Result<()> {
    let parent = path.parent().ok_or(TaskError::Command)?;
    canonical_directory(parent)?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    canonical_directory(path)
}

fn canonical_directory(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || fs::canonicalize(path)? != path
        || !fs::symlink_metadata(path)?.is_dir()
    {
        return Err(TaskError::Command);
    }
    Ok(())
}

fn create_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn regular(metadata: &Metadata, limit: u64) -> Result<()> {
    if !metadata.is_file() || metadata.len() > limit {
        return Err(TaskError::Command);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(TaskError::Command);
        }
    }
    Ok(())
}

fn verify_file(file: &File, path: &Path, earlier: &Metadata, limit: u64) -> Result<()> {
    let open = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    for item in [&open, &named] {
        regular(item, limit)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if item.dev() != earlier.dev() || item.ino() != earlier.ino() {
                return Err(TaskError::Command);
            }
        }
        #[cfg(not(unix))]
        let _ = earlier;
    }
    Ok(())
}

fn read_regular(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let initial = fs::symlink_metadata(path)?;
    regular(&initial, limit)?;
    let mut file = File::open(path)?;
    verify_file(&file, path, &initial, limit)?;
    let mut bytes = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut bytes)?;
    verify_file(&file, path, &initial, limit)?;
    if bytes.len() as u64 > limit {
        return Err(TaskError::Command);
    }
    Ok(bytes)
}

fn equal_bytes(path: &Path, expected: &[u8]) -> Result<()> {
    if read_regular(path, expected.len() as u64)? != expected {
        return Err(TaskError::Command);
    }
    Ok(())
}

fn git_executable() -> Result<PathBuf> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let executable = Path::new("/usr/bin/git")
            .canonicalize()
            .map_err(|_| TaskError::Unavailable)?;
        if executable.is_file() {
            return Ok(executable);
        }
    }
    Err(TaskError::Unavailable)
}

fn git(
    cwd: &Path,
    metadata: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    expected_exit: i32,
) -> Result<Vec<u8>> {
    canonical_directory(cwd)?;
    canonical_directory(metadata)?;
    let stdout = tempfile()?;
    let child = Command::new(git_executable()?)
        .env_clear()
        .envs([
            ("PATH", "/usr/bin:/bin"),
            ("LC_ALL", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ALLOW_PROTOCOL", ""),
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_OPTIONAL_LOCKS", "0"),
        ])
        .current_dir(cwd)
        .arg("--git-dir")
        .arg(metadata)
        .arg("--work-tree")
        .arg(cwd)
        .args([
            "--no-pager",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.autocrlf=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let mut child = ChildGuard(child);
    let deadline = Instant::now() + GIT_TIMEOUT;
    loop {
        if stdout.metadata()?.len() > CAPTURE_BYTES || Instant::now() >= deadline {
            return Err(TaskError::Command);
        }
        if let Some(status) = child.0.try_wait()? {
            if status.code() != Some(expected_exit) {
                return Err(TaskError::Command);
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    use std::io::Seek;
    let mut stdout = stdout;
    stdout.rewind()?;
    let mut bytes = Vec::new();
    stdout.take(CAPTURE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > CAPTURE_BYTES {
        return Err(TaskError::Command);
    }
    Ok(bytes)
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
