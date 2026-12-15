use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::{NamedTempFile, tempfile};

use crate::GitError;
use crate::identity::command_path;

const LIMIT: u64 = 512 * 1024;
const INTERVAL: Duration = Duration::from_millis(5);
pub(crate) const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub(crate) struct Git(PathBuf);

impl Git {
    pub(crate) fn discover() -> Result<Self, GitError> {
        #[cfg(target_os = "linux")]
        let candidates = [PathBuf::from("/usr/bin/git")];

        #[cfg(target_os = "macos")]
        let candidates = [PathBuf::from("/usr/bin/git")];

        #[cfg(windows)]
        let candidates = {
            let from_install = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
                .into_iter()
                .filter_map(std::env::var_os)
                .map(|path| PathBuf::from(path).join("Git/cmd/git.exe"));

            let from_path = std::env::var_os("PATH").unwrap_or_default();
            from_install
                .chain(
                    std::env::split_paths(&from_path)
                        .filter(|root| root.is_absolute())
                        .map(|root| root.join("git.exe")),
                )
                .collect::<Vec<_>>()
        };

        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let candidates: [PathBuf; 0] = [];

        candidates
            .into_iter()
            .find_map(|path| {
                let executable = path.canonicalize().ok()?;
                executable.is_file().then_some(Self(executable))
            })
            .ok_or(GitError::Unavailable)
    }

    pub(crate) fn at(&self, path: &Path) -> Command {
        #[cfg(windows)]
        let sink = "NUL";
        #[cfg(not(windows))]
        let sink = "/dev/null";

        let mut command = Command::new(&self.0);
        command
            .current_dir(path)
            .env_clear()
            .envs([
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", sink),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_ALLOW_PROTOCOL", ""),
                ("GIT_OPTIONAL_LOCKS", "0"),
                ("GIT_NO_REPLACE_OBJECTS", "1"),
                ("GIT_NO_LAZY_FETCH", "1"),
                ("GIT_LITERAL_PATHSPECS", "1"),
                ("LC_ALL", "C"),
            ])
            .arg("--no-pager")
            .arg("-c")
            .arg(format!("core.hooksPath={sink}"))
            .arg("-c")
            .arg(format!("core.attributesFile={sink}"))
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.quotePath=false",
                "-c",
                "core.commitGraph=false",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "maintenance.auto=false",
                "-c",
                "gc.auto=0",
                "-c",
                "user.name=Forgecrade",
                "-c",
                "user.email=workflow@example.invalid",
            ]);
        #[cfg(windows)]
        {
            if let Some(root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", root);
            }
            if let Some(bin) = self.0.parent() {
                command.env("PATH", command_path(bin));
            }
        }
        #[cfg(not(windows))]
        command.env("PATH", "/usr/bin:/bin");
        command
    }

    pub(crate) fn explicit(&self, path: &Path, git_dir: &Path) -> Command {
        let mut command = self.at(path);
        command
            .arg("--git-dir")
            .arg(command_path(git_dir))
            .arg("--work-tree")
            .arg(command_path(path));
        command
    }
}

pub(crate) fn run(
    command: &mut Command,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    input: &[u8],
) -> Result<Vec<u8>, GitError> {
    output(command.args(args), input, LIMIT)
}

pub(crate) fn output(command: &mut Command, input: &[u8], limit: u64) -> Result<Vec<u8>, GitError> {
    output_before(command, input, limit, Instant::now() + TIMEOUT)
}

pub(crate) fn output_before(
    command: &mut Command,
    input: &[u8],
    limit: u64,
    deadline: Instant,
) -> Result<Vec<u8>, GitError> {
    let deadline = deadline.min(Instant::now() + TIMEOUT);
    if Instant::now() >= deadline {
        return Err(GitError::Timeout);
    }
    let stdout = NamedTempFile::new()?;
    let stdin = if input.is_empty() {
        Stdio::null()
    } else {
        let mut file = tempfile()?;
        file.write_all(input)?;
        use std::io::Seek;
        file.rewind()?;
        Stdio::from(file)
    };
    let child = command
        .stdin(stdin)
        .stdout(stdout.reopen()?)
        .stderr(Stdio::null())
        .spawn()?;
    let status = ChildGuard(child).wait_until(deadline, &stdout, limit)?;
    if !status.success() {
        return Err(GitError::Exit(status.code()));
    }

    let mut bytes = Vec::new();
    stdout.reopen()?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(GitError::Limit);
    }
    Ok(bytes)
}

pub(crate) fn line(bytes: Vec<u8>) -> Result<String, GitError> {
    let text = String::from_utf8(bytes)?;
    text.strip_suffix('\n')
        .filter(|line| !line.contains(['\n', '\r', '\0']))
        .map(str::to_owned)
        .ok_or(GitError::Unverified)
}

struct ChildGuard(Child);

impl ChildGuard {
    fn wait_until(
        mut self,
        deadline: Instant,
        capture: &NamedTempFile,
        limit: u64,
    ) -> Result<ExitStatus, GitError> {
        loop {
            if capture.as_file().metadata()?.len() > limit {
                return Err(GitError::Limit);
            }
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(GitError::Timeout);
            }
            thread::sleep(INTERVAL);
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub(crate) struct RefTransaction {
    stdin: ChildStdin,
    stdout: BufReader<File>,
    process: ChildGuard,
    capture: NamedTempFile,
    deadline: Instant,
}

impl RefTransaction {
    pub(crate) fn start(command: &mut Command) -> Result<Self, GitError> {
        let capture = NamedTempFile::new()?;
        let mut process = ChildGuard(
            command
                .stdin(Stdio::piped())
                .stdout(capture.reopen()?)
                .stderr(Stdio::null())
                .spawn()?,
        );
        let stdin = process.0.stdin.take().ok_or(GitError::Unverified)?;
        let stdout = BufReader::new(capture.reopen()?);
        let mut transaction = Self {
            stdin,
            stdout,
            process,
            capture,
            deadline: Instant::now() + TIMEOUT,
        };
        transaction.send(b"start\n", b"start: ok\n")?;
        Ok(transaction)
    }

    pub(crate) fn send(&mut self, input: &[u8], reply: &[u8]) -> Result<(), GitError> {
        if Instant::now() >= self.deadline {
            return Err(GitError::Timeout);
        }
        self.stdin.write_all(input)?;
        self.stdin.flush()?;
        let mut received = Vec::with_capacity(reply.len());
        while received.len() < reply.len() {
            self.stdout
                .by_ref()
                .take((reply.len() - received.len()) as u64)
                .read_until(b'\n', &mut received)?;
            if !reply.starts_with(&received) {
                return Err(GitError::Unverified);
            }
            if received == reply {
                return Ok(());
            }
            if let Some(status) = self.process.0.try_wait()? {
                return Err(GitError::Exit(status.code()));
            }
            if Instant::now() >= self.deadline {
                return Err(GitError::Timeout);
            }
            thread::sleep(INTERVAL);
        }
        Err(GitError::Unverified)
    }

    pub(crate) fn finish(self) -> Result<(), GitError> {
        let Self {
            stdin,
            process,
            capture,
            deadline,
            ..
        } = self;
        drop(stdin);
        let status = process.wait_until(deadline, &capture, 1024)?;
        status
            .success()
            .then_some(())
            .ok_or(GitError::Exit(status.code()))
    }
}

pub(crate) fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}
