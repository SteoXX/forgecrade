use forgecrade_platform::FileLease;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use sha1::{Digest, Sha1};
use tempfile::Builder;

use crate::model::{Destination, Job, Module, Oid, Plan, Review, Scenario, Vote};
use crate::planner::InvoiceError;

type Result<T> = std::result::Result<T, InvoiceError>;

const BASE: &str = "Synthetic project for Forgecrade.\n";
const GIT: &str = "/usr/bin/git";
const FLOCK: &str = "/usr/bin/flock";
const MAX_OUTPUT: usize = 65_536;
const MAX_OBJECT: usize = 4096;
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const STAMP: &str = "Fixture <fixture@example.invalid> 946684800 +0000";
const FILES: [&str; 5] = [
    "README.md",
    "net.txt",
    "summary.txt",
    "tax.txt",
    "total.txt",
];

pub(crate) struct Repository {
    root: PathBuf,
    path: PathBuf,
}

pub(crate) enum Publication {
    Pending,
    Conflict,
    Invalidated,
    Integrated(Oid),
}

pub(crate) struct Input {
    net: u16,
    tax: u16,
    task: Module,
    attempt: u8,
    scenario: Scenario,
}

impl Input {
    pub(crate) fn calculate(&self) -> Result<u16> {
        let value = match self.task {
            Module::Net => 100,
            Module::Tax => match (self.attempt, self.scenario) {
                (1, _) => 21,
                (_, Scenario::Exhausted) => 20,
                _ => 22,
            },
            Module::Total => self.net + self.tax,
            Module::Summary => self.net * 2,
        };
        verified(value <= 999)?;
        Ok(value)
    }
}

fn verified(ok: bool) -> Result<()> {
    ok.then_some(()).ok_or(InvoiceError::Repository)
}

fn directory(path: &Path) -> Result<()> {
    let attributes = fs::symlink_metadata(path)?;
    verified(attributes.is_dir() && fs::canonicalize(path)? == path)
}

fn missing(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

fn get_file(path: &Path, max: usize) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    verified(metadata.is_file() && metadata.len() <= max as u64)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        verified(metadata.nlink() == 1)?;
    }
    let bytes = bounded(File::open(path)?, max)?;
    verified(bytes.len() as u64 == metadata.len())?;
    Ok(bytes)
}

fn bounded(read: impl Read, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    read.take(max as u64 + 1).read_to_end(&mut bytes)?;
    verified(bytes.len() <= max)?;
    Ok(bytes)
}

struct Output {
    code: i32,
    bytes: Vec<u8>,
}

impl Output {
    fn trim(&self) -> Result<&str> {
        Ok(std::str::from_utf8(&self.bytes)
            .map_err(|_| InvoiceError::Repository)?
            .trim_end())
    }
}

// Git effects use a trusted flock. The Git process retains this lock if the
// coordinator exits before a child finishes.
fn git_command(cwd: &Path, write_root: Option<&Path>) -> Result<Command> {
    directory(cwd)?;
    if !cfg!(target_os = "linux") {
        verified(write_root.is_none())?;
        return forgecrade_git::repository_command(cwd)
            .map_err(|_| InvoiceError::UnsupportedPlatform);
    }
    let mut command = if let Some(root) = write_root {
        directory(root)?;
        let mut command = Command::new(FLOCK);
        command
            .args(["--nonblock", "--conflict-exit-code", "75", "--no-fork"])
            .arg(root)
            .arg(GIT);
        command
    } else {
        Command::new(GIT)
    };
    command
        .current_dir(cwd)
        .env_clear()
        .envs([
            ("PATH", "/usr/bin:/bin"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ALLOW_PROTOCOL", ""),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_AUTHOR_NAME", "Fixture"),
            ("GIT_AUTHOR_EMAIL", "fixture@example.invalid"),
            ("GIT_COMMITTER_NAME", "Fixture"),
            ("GIT_COMMITTER_EMAIL", "fixture@example.invalid"),
            ("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z"),
            ("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z"),
            ("LC_ALL", "C"),
        ])
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "gc.auto=0",
        ]);
    Ok(command)
}

fn git<I, A>(
    cwd: &Path,
    args: I,
    input: &[u8],
    allowed: &[i32],
    write_root: Option<&Path>,
) -> Result<Output>
where
    I: IntoIterator<Item = A>,
    A: AsRef<OsStr>,
{
    let mut command = git_command(cwd, write_root)?;
    command
        .args(args)
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().ok_or(InvoiceError::Repository)?;
    let stderr = child.stderr.take().ok_or(InvoiceError::Repository)?;
    let stdin = child.stdin.take();
    let (result, code) = thread::scope(|scope| {
        let read = scope.spawn(|| bounded(stdout, MAX_OUTPUT));
        let errors = scope.spawn(|| bounded(stderr, MAX_OUTPUT));
        let feed = scope.spawn(move || {
            if let Some(mut stdin) = stdin {
                stdin.write_all(input)?;
            }
            Ok::<_, io::Error>(())
        });
        let started = Instant::now();
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().ok_or(InvoiceError::Repository),
                Ok(None) if started.elapsed() < GIT_TIMEOUT => {
                    thread::sleep(Duration::from_millis(2));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(InvoiceError::GitTimeout);
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(error.into());
                }
            }
        };
        let collected: Result<Vec<u8>> = (|| {
            errors.join().map_err(|_| InvoiceError::Repository)??;
            if code.as_ref().is_ok_and(|code| allowed.contains(code)) {
                feed.join().map_err(|_| InvoiceError::Repository)??;
            } else {
                let _ = feed.join();
            }
            read.join().map_err(|_| InvoiceError::Repository)?
        })();
        (collected, code)
    });
    let code = code?;
    if code == 75 {
        return Err(InvoiceError::GitBusy);
    }
    verified(allowed.contains(&code))?;
    Ok(Output {
        code,
        bytes: result?,
    })
}

fn read(cwd: &Path, args: &[&str]) -> Result<Output> {
    git(cwd, args, &[], &[0], None)
}

fn oid(out: &Output) -> Result<Oid> {
    Ok(Oid::parse(out.trim()?)?)
}

fn object_id(kind: &str, bytes: &[u8]) -> Oid {
    let mut hash = Sha1::new();
    hash.update(format!("{kind} {}\0", bytes.len()));
    hash.update(bytes);
    Oid::from_bytes(hash.finalize().into())
}

struct Header<'a> {
    id: Oid,
    kind: &'a str,
    size: usize,
}

fn header(line: &str) -> Result<Header<'_>> {
    let mut parts = line.split(' ');
    let id = Oid::parse(parts.next().ok_or(InvoiceError::Repository)?)?;
    let kind = parts.next().ok_or(InvoiceError::Repository)?;
    let size = parts
        .next()
        .and_then(|v| v.parse::<usize>().ok())
        .ok_or(InvoiceError::Repository)?;
    verified(
        parts.next().is_none() && matches!(kind, "commit" | "tree" | "blob") && size <= MAX_OBJECT,
    )?;
    Ok(Header { id, kind, size })
}

fn object(cwd: &Path, spec: &str, kind: &str) -> Result<(Oid, Vec<u8>)> {
    let input = format!("{spec}\n");
    let result = git(
        cwd,
        ["cat-file", "--batch-check"],
        input.as_bytes(),
        &[0],
        None,
    )?;
    let metadata = header(result.trim()?)?;
    verified(metadata.kind == kind)?;
    let result = read(cwd, &["cat-file", kind, &metadata.id.to_string()])?;
    verified(result.bytes.len() == metadata.size && object_id(kind, &result.bytes) == metadata.id)?;
    Ok((metadata.id, result.bytes))
}

fn numeric(bytes: &[u8]) -> Result<u16> {
    let digits = bytes.strip_suffix(b"\n").ok_or(InvoiceError::Repository)?;
    verified((1..=3).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit))?;
    Ok(digits
        .iter()
        .fold(0, |value, byte| value * 10 + u16::from(byte - b'0')))
}

fn file(plan: &Plan, module: Module) -> &'static str {
    match module {
        Module::Net => "net.txt",
        Module::Tax => "tax.txt",
        Module::Total => "total.txt",
        Module::Summary if plan.seed.scenario == Scenario::Conflict => "total.txt",
        Module::Summary => "summary.txt",
    }
}

fn files(cwd: &Path, sha: Oid) -> Result<Vec<(String, Oid)>> {
    let out = read(cwd, &["ls-tree", "-z", &sha.to_string()])?;
    let names = std::str::from_utf8(&out.bytes).map_err(|_| InvoiceError::Repository)?;
    names
        .split_terminator('\0')
        .map(|entry| {
            let (header, name) = entry.split_once('\t').ok_or(InvoiceError::Repository)?;
            let raw_id = header
                .strip_prefix("100644 blob ")
                .ok_or(InvoiceError::Repository)?;
            verified(FILES.contains(&name))?;
            let id = Oid::parse(raw_id)?;
            verified(object(cwd, &id.to_string(), "blob")?.0 == id)?;
            Ok((name.to_owned(), id))
        })
        .collect()
}

fn merge(
    cwd: &Path,
    parents: &[Oid],
    message: &str,
    guarded_root: Option<&Path>,
    guard: &impl Fn() -> Result<()>,
) -> Result<Option<Oid>> {
    let [left, right] = parents else {
        return Err(InvoiceError::Repository);
    };
    guard()?;
    let (left, right) = (left.to_string(), right.to_string());
    let tree = git(
        cwd,
        ["merge-tree", "--write-tree", &left, &right],
        &[],
        &[0, 1],
        guarded_root,
    )?;
    if tree.code == 1 {
        return Ok(None);
    }
    guard()?;
    let change = git(
        cwd,
        [
            "commit-tree",
            tree.trim()?,
            "-p",
            &left,
            "-p",
            &right,
            "-m",
            message,
        ],
        &[],
        &[0],
        guarded_root,
    )?;
    Ok(Some(oid(&change)?))
}

impl Repository {
    pub(crate) fn new(root: &Path) -> Result<Self> {
        let root = std::path::absolute(root)?;
        let path = root.join("repo");
        Ok(Self { root, path })
    }

    pub(crate) fn available() -> bool {
        cfg!(target_os = "linux") && Path::new(GIT).is_file() && Path::new(FLOCK).is_file()
    }

    pub(crate) fn assert_idle(&self) -> Result<()> {
        self.idle_guard().map(drop)
    }

    pub(crate) fn idle_guard(&self) -> Result<FileLease> {
        directory(&self.root)?;
        let root = File::open(&self.root)?;
        FileLease::acquire(root).map_err(|_| InvoiceError::GitBusy)
    }

    fn shell(&self, cwd: &Path, args: &[&str]) -> Result<Output> {
        git(cwd, args, &[], &[0], Some(&self.root))
    }

    pub(crate) fn seed(&self, guard: &impl Fn() -> Result<()>) -> Result<Oid> {
        guard()?;
        forgecrade_platform::private_directory()
            .recursive(true)
            .create(&self.root)?;
        directory(&self.root)?;
        if missing(&self.path)? {
            let stage = Builder::new().prefix(".seed-").tempdir_in(&self.root)?;
            let staging = fs::canonicalize(stage.path())?;
            guard()?;
            self.shell(
                &staging,
                &[
                    "init",
                    "--template=",
                    "--object-format=sha1",
                    "-q",
                    "-b",
                    "main",
                ],
            )?;
            guard()?;
            let path = staging.join("README.md");
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path)?
                .write_all(BASE.as_bytes())?;
            guard()?;
            self.shell(&staging, &["add", "--", "README.md"])?;
            guard()?;
            self.shell(&staging, &["commit", "-qm", "seed"])?;
            verified(missing(&self.path)?)?;
            guard()?;
            let stage_path = stage.keep();
            fs::rename(stage_path, &self.path)?;
        }
        let base = self.base()?;
        verified(self.destination()?.is_none())?;
        Ok(base)
    }

    fn validate_metadata(&self) -> Result<()> {
        directory(&self.root)?;
        directory(&self.path)?;
        let metadata = self.path.join(".git");
        for path in [
            &metadata,
            &metadata.join("objects"),
            &metadata.join("objects/info"),
        ] {
            directory(path)?;
        }
        for path in [
            "objects/info/alternates",
            "objects/info/http-alternates",
            "commondir",
            "config.worktree",
            "info/attributes",
            "shallow",
            "info/grafts",
        ] {
            verified(missing(&metadata.join(path))?)?;
        }
        let config = metadata.join("config");
        get_file(&config, MAX_OBJECT)?;
        let out = read(
            &self.path,
            &[
                "config",
                "--file",
                ".git/config",
                "--no-includes",
                "--null",
                "--list",
            ],
        )?;
        verified(out.bytes.split_terminator_byte().all(|entry| {
            matches!(
                entry,
                b"core.repositoryformatversion\n0"
                    | b"core.filemode\ntrue"
                    | b"core.filemode\nfalse"
                    | b"core.bare\nfalse"
                    | b"core.logallrefupdates\ntrue"
            )
        }))?;
        Ok(())
    }

    pub(crate) fn base(&self) -> Result<Oid> {
        self.validate_metadata()?;
        let head = oid(&read(&self.path, &["rev-parse", "--verify", "HEAD"])?)?;
        verified(
            read(&self.path, &["symbolic-ref", "--no-recurse", "HEAD"])?.trim()?
                == "refs/heads/main",
        )?;
        let top = read(&self.path, &["rev-parse", "--show-toplevel"])?;
        verified(Path::new(top.trim()?) == self.path)?;
        let entries = files(&self.path, head)?;
        verified(entries.len() == 1 && entries[0].0 == "README.md")?;
        verified(
            read(&self.path, &["show", &format!("{head}:README.md")])?.bytes == BASE.as_bytes(),
        )?;
        verified(get_file(&self.path.join("README.md"), MAX_OBJECT)? == BASE.as_bytes())?;
        verified(fs::read_dir(&self.path)?.count() == 2 && clean(&self.path)?)?;
        verified(object(&self.path, &head.to_string(), "commit")?.0 == head)?;
        Ok(head)
    }

    fn destination(&self) -> Result<Option<Oid>> {
        self.validate_metadata()?;
        let symbol = git(
            &self.path,
            ["symbolic-ref", "--no-recurse", "-q", Destination::REF],
            &[],
            &[0, 1],
            None,
        )?;
        if symbol.code == 0 {
            return Err(InvoiceError::SymbolicRef);
        }
        let result = git(
            &self.path,
            ["rev-parse", "--quiet", "--verify", Destination::REF],
            &[],
            &[0, 1],
            None,
        )?;
        if result.code == 1 {
            return Ok(None);
        }
        Ok(Some(oid(&result)?))
    }

    pub(crate) fn verify(&self, plan: &Plan, require_destination_absent: bool) -> Result<()> {
        verified(self.base()? == plan.seed.base_sha)?;
        if require_destination_absent {
            verified(self.destination()?.is_none())?;
        }
        for previous in &plan.reviews {
            verified(self.review(plan, &previous.job())? == *previous)?;
        }
        Ok(())
    }

    fn checkout(&self, job: &Job) -> PathBuf {
        self.root.join(job.name())
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn parent(&self, sha: Oid) -> Result<Oid> {
        oid(&read(
            &self.path,
            &["show", "-s", "--format=%P", &sha.to_string()],
        )?)
    }

    pub(crate) fn head(&self, job: &Job) -> Result<Oid> {
        let checkout = self.checkout(job);
        directory(&checkout)?;
        get_file(&checkout.join(".git"), MAX_OBJECT)?;
        let common = read(
            &checkout,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let top = read(&checkout, &["rev-parse", "--show-toplevel"])?;
        let porcelain = read(&self.path, &["worktree", "list", "--porcelain", "-z"])?;
        let path_record = format!(
            "worktree {}",
            checkout.to_str().ok_or(InvoiceError::Repository)?
        );
        verified(
            Path::new(common.trim()?) == self.path.join(".git")
                && Path::new(top.trim()?) == checkout
                && porcelain
                    .bytes
                    .split_terminator_byte()
                    .any(|entry| entry == path_record.as_bytes())
                && read(&checkout, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim()? == "HEAD",
        )?;
        oid(&read(&checkout, &["rev-parse", "--verify", "HEAD"])?)
    }

    pub(crate) fn verify_input(&self, job: &Job, input: Oid) -> Result<()> {
        let (_, body) = object(&self.path, &input.to_string(), "commit")?;
        match job.parents.as_slice() {
            [parent] => verified(*parent == input),
            [left, right] if job.task == Module::Total && job.attempt == 1 => {
                let mut entries = files(&self.path, *left)?;
                entries.extend(files(&self.path, *right)?);
                entries.sort();
                entries.dedup();
                verified(entries.len() == 3 && entries == files(&self.path, input)?)?;
                let tree = oid(&read(
                    &self.path,
                    &["rev-parse", &format!("{input}^{{tree}}")],
                )?)?;
                let expected = format!(
                    "tree {tree}\nparent {left}\nparent {right}\nauthor {STAMP}\ncommitter {STAMP}\n\nPinned dependencies\n"
                );
                verified(body == expected.as_bytes())
            }
            _ => Err(InvoiceError::Repository),
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn prepare_offline(&self, job: &Job, guard: &impl Fn() -> Result<()>) -> Result<()> {
        self.validate_metadata()?;
        let path = self.checkout(job);
        if missing(&path)? {
            return self.prepare(job, guard);
        }
        self.assert_idle()?;
        let input = self.head(job)?;
        self.verify_input(job, input)?;
        verified(clean(&path)?)
    }

    pub(crate) fn prepare(&self, job: &Job, guard: &impl Fn() -> Result<()>) -> Result<()> {
        self.validate_metadata()?;
        self.assert_idle()?;
        let path = self.checkout(job);
        verified(missing(&path)?)?;
        let input = match job.parents.as_slice() {
            [base] => *base,
            parents => merge(
                &self.path,
                parents,
                "Pinned dependencies",
                Some(&self.root),
                guard,
            )?
            .ok_or(InvoiceError::Repository)?,
        };
        self.verify_input(job, input)?;
        files(&self.path, input)?;
        guard()?;
        let args: [OsString; 6] = [
            "worktree".into(),
            "add".into(),
            "-q".into(),
            "--detach".into(),
            path.as_os_str().to_owned(),
            input.to_string().into(),
        ];
        git(&self.path, args, &[], &[0], Some(&self.root))?;
        verified(self.head(job)? == input && clean(&path)?)
    }

    pub(crate) fn input(&self, plan: &Plan, job: &Job) -> Result<Input> {
        self.validate_metadata()?;
        let path = self.checkout(job);
        let head = self.head(job)?;
        self.verify_input(job, head)?;
        verified(clean(&path)?)?;
        let numeric_input = |name| numeric(&get_file(&path.join(name), 4)?);
        Ok(Input {
            net: if matches!(job.task, Module::Total | Module::Summary) {
                numeric_input("net.txt")?
            } else {
                0
            },
            tax: if job.task == Module::Total {
                numeric_input("tax.txt")?
            } else {
                0
            },
            task: job.task,
            attempt: job.attempt,
            scenario: plan.seed.scenario,
        })
    }

    pub(crate) fn commit(
        &self,
        plan: &Plan,
        job: &Job,
        value: u16,
        guard: &impl Fn() -> Result<()>,
    ) -> Result<()> {
        self.validate_metadata()?;
        let parent = self.head(job)?;
        self.verify_input(job, parent)?;
        let path = self.checkout(job);
        verified(
            value <= 999 && (plan.seed.runtime.is_none() || plan.seed.expected(job.task) == value),
        )?;
        let name = file(plan, job.task);
        let output = path.join(name);
        let bytes = format!("{value}\n");
        guard()?;
        let message = format!("{} {}", plan.seed.run, job.name());
        if !clean(&path)? {
            // A confirmed answer may already be on disk or in the index.
            // Only the exact authorized bytes on the verified input are reusable.
            verified(
                plan.seed.runtime.is_some()
                    && plan.seed.expected(job.task) == value
                    && get_file(&output, 4)? == bytes.as_bytes(),
            )?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                verified(fs::symlink_metadata(&output)?.permissions().mode() & 0o111 == 0)?;
            }
            let status = read(
                &path,
                &[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignored",
                ],
            )?;
            let (unstaged, staged) = if job.attempt == 1 {
                ("??", "A ")
            } else {
                (" M", "M ")
            };
            if status.bytes == format!("{staged} {name}\n").as_bytes() {
                let blob = object_id("blob", bytes.as_bytes());
                let index = read(&path, &["ls-files", "--stage", "--", name])?;
                verified(index.bytes == format!("100644 {blob} 0\t{name}\n").as_bytes())?;
                guard()?;
                self.shell(&path, &["commit", "-qm", &message])?;
                return Ok(());
            }
            verified(status.bytes == format!("{unstaged} {name}\n").as_bytes())?;
        } else {
            let prior = if job.attempt == 2 {
                let prior = object(&self.path, &format!("{parent}:{name}"), "blob")?.1;
                verified(get_file(&output, 4)? == prior)?;
                if prior == bytes.as_bytes() {
                    guard()?;
                    self.shell(&path, &["commit", "--allow-empty", "-qm", &message])?;
                    return Ok(());
                }
                Some(prior)
            } else {
                None
            };
            // Stage outside the checkout, on its filesystem. A crash can leave
            // private scratch bytes but never a partially installed target.
            let mut staged = tempfile::NamedTempFile::new_in(&self.root)?;
            staged.write_all(bytes.as_bytes())?;
            staged.as_file().sync_all()?;
            let _owner = self.idle_guard()?;
            verified(self.head(job)? == parent && clean(&path)?)?;
            guard()?;
            if let Some(prior) = prior {
                verified(get_file(&output, 4)? == prior)?;
                staged.persist(&output).map_err(|e| e.error)?;
            } else {
                verified(missing(&output)?)?;
                staged.persist_noclobber(&output).map_err(|e| e.error)?;
            }
            #[cfg(unix)]
            File::open(&path)?.sync_all()?;
        }
        guard()?;
        verified(get_file(&output, 4)? == bytes.as_bytes())?;
        self.shell(&path, &["add", "--", name])?;
        guard()?;
        self.shell(&path, &["commit", "-qm", &message])?;
        Ok(())
    }

    pub(crate) fn review(&self, plan: &Plan, job: &Job) -> Result<Review> {
        self.validate_metadata()?;
        let sha = self.head(job)?;
        verified(object(&self.path, &sha.to_string(), "commit")?.0 == sha)?;
        let change = sha.to_string();
        let parent = oid(&read(&self.path, &["show", "-s", "--format=%P", &change])?)?;
        self.verify_input(job, parent)?;
        let message = format!("{} {}", plan.seed.run, job.name());
        verified(read(&self.path, &["show", "-s", "--format=%s", &change])?.trim()? == message)?;
        let file = file(plan, job.task);
        let changed = read(
            &self.path,
            &[
                "diff",
                "--no-ext-diff",
                "--no-renames",
                "--name-only",
                "-z",
                &parent.to_string(),
                &change,
                "--",
            ],
        )?;
        let unchanged = job.attempt == 2 && changed.bytes.is_empty();
        let entry = read(&self.path, &["ls-tree", &change, "--", file])?;
        let mode = entry.bytes.get(..6);
        let blob = match mode {
            Some(b"100644" | b"100755") => object(&self.path, &format!("{change}:{file}"), "blob")
                .ok()
                .map(|(_, bytes)| bytes),
            _ => None,
        };
        let arithmetic =
            blob.as_deref().and_then(|b| numeric(b).ok()) == Some(plan.seed.expected(job.task));
        let permitted_paths = unchanged || changed.bytes == [file.as_bytes(), &[0]].concat();
        let output = self.checkout(job).join(file);
        let scope = permitted_paths
            && mode == Some(b"100644")
            && clean(&self.checkout(job))?
            && blob.as_ref().is_some_and(|bytes| {
                numeric(bytes).is_ok() && get_file(&output, 4).is_ok_and(|data| data == *bytes)
            });
        Ok(Review {
            task: job.task,
            attempt: job.attempt,
            parents: job.parents.clone(),
            sha,
            scope: Vote { sha, pass: scope },
            arithmetic: Vote {
                sha,
                pass: arithmetic,
            },
            unchanged: unchanged.then_some(true),
            turn: None,
        })
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn deliver_offline(
        &self,
        plan: &Plan,
        owner: bool,
        guard: &impl Fn() -> Result<()>,
    ) -> Result<Oid> {
        self.verify_history(plan)?;
        let gate = plan.gate.as_ref().ok_or(InvoiceError::Conflict)?;
        let sha = gate.candidate_sha.ok_or(InvoiceError::Conflict)?;
        verified(
            plan.status == crate::Status::Approved
                && plan
                    .candidate
                    .as_ref()
                    .is_some_and(|c| c.pass && c.sha == sha)
                && self.base()? == gate.base_sha
                && gate.sources.len() == 3,
        )?;
        let entries = files(&self.path, sha)?;
        verified(entries.iter().map(|(name, _)| name.as_str()).eq([
            "README.md",
            "net.txt",
            "tax.txt",
            "total.txt",
        ]))?;
        for source in &gate.sources {
            read(
                &self.path,
                &[
                    "merge-base",
                    "--is-ancestor",
                    &source.sha.to_string(),
                    &sha.to_string(),
                ],
            )?;
            let bytes = object(
                &self.path,
                &format!("{sha}:{}", file(plan, source.task)),
                "blob",
            )?
            .1;
            verified(numeric(&bytes)? == plan.seed.expected(source.task))?;
        }
        if owner {
            verified(self.destination()?.is_none())?;
            let updates = format!(
                "verify refs/heads/main {}\ncreate {} {sha}\nprepare\n",
                gate.base_sha,
                Destination::REF
            );
            commit_reference(&self.path, &self.root, updates.as_bytes(), guard)?;
        }
        verified(self.destination()? == Some(sha))?;
        Ok(sha)
    }

    fn sources(plan: &Plan) -> Vec<crate::Source> {
        if let Some(gate) = &plan.gate {
            return gate.sources.clone();
        }
        plan.reviews
            .iter()
            .map(|r| crate::Source {
                task: r.task,
                attempt: r.attempt,
                parents: r.parents.clone(),
                sha: r.sha,
            })
            .collect()
    }

    fn verify_history(&self, plan: &Plan) -> Result<()> {
        self.validate_metadata()?;
        let check = |sha: Oid| -> Result<()> {
            verified(object(&self.path, &sha.to_string(), "commit")?.0 == sha)?;
            object(&self.path, &format!("{sha}^{{tree}}"), "tree")?;
            Ok(())
        };
        check(plan.seed.base_sha)?;
        if let Some(sha) = plan.integrated_sha {
            check(sha)?;
        }
        if let Some(sha) = plan.gate.as_ref().and_then(|g| g.candidate_sha) {
            check(sha)?;
        }
        for source in &Self::sources(plan) {
            check(source.sha)?;
            let label = file(plan, source.task);
            let (_, bytes) = object(&self.path, &format!("{}:{label}", source.sha), "blob")?;
            let arithmetic = numeric(&bytes)? == plan.seed.expected(source.task);
            let review = plan
                .reviews
                .iter()
                .find(|r| {
                    r.task == source.task && r.attempt == source.attempt && r.sha == source.sha
                })
                .ok_or(InvoiceError::Repository)?;
            verified(
                review.parents == source.parents
                    && review.scope.pass
                    && review.arithmetic.pass == arithmetic,
            )?;
            if plan.gate.is_some() {
                verified(review.passed()?)?;
            }
            let parent = oid(&read(
                &self.path,
                &["show", "-s", "--format=%P", &source.sha.to_string()],
            )?)?;
            if plan.seed.runtime.is_none() {
                self.verify_input(&review.job(), parent)?;
            }
            if let Some(turn) = &review.turn {
                verified(
                    turn.input_sha
                        == oid(&read(
                            &self.path,
                            &["show", "-s", "--format=%P", &source.sha.to_string()],
                        )?)?,
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn diff(&self, plan: &Plan) -> Result<String> {
        use std::fmt::Write as _;
        if plan.seed.runtime.is_some()
            || plan.status != crate::Status::AwaitingApproval
            || !Self::available()
        {
            self.verify_history(plan)?;
        } else {
            self.verify(plan, true)?;
        }
        let mut diff = String::new();
        for source in &Self::sources(plan) {
            let observed = plan
                .reviews
                .iter()
                .find(|review| review.sha == source.sha)
                .ok_or(InvoiceError::Repository)?;
            let previous = if source.attempt == 2 {
                let first = source.parents.first().ok_or(InvoiceError::Repository)?;
                plan.reviews
                    .iter()
                    .find(|review| review.sha == *first)
                    .ok_or(InvoiceError::Repository)?
            } else {
                observed
            };
            let parent = oid(&read(
                &self.path,
                &["show", "-s", "--format=%P", &previous.sha.to_string()],
            )?)?;
            let label = file(plan, source.task);
            if plan.seed.runtime.is_some()
                || plan.status != crate::Status::AwaitingApproval
                || !Self::available()
            {
                let prior = files(&self.path, parent)?;
                if let Some((_, blob)) = prior.iter().find(|(name, _)| name == label) {
                    numeric(&object(&self.path, &blob.to_string(), "blob")?.1)?;
                }
            }
            let section = read(
                &self.path,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--no-color",
                    &parent.to_string(),
                    &source.sha.to_string(),
                    "--",
                    label,
                ],
            )?;
            let text = std::str::from_utf8(&section.bytes).map_err(|_| InvoiceError::Repository)?;
            let title = observed.job().name();
            writeln!(diff, "{title} · {}", source.sha).map_err(|_| InvoiceError::Repository)?;
            diff.push_str(text);
            diff.push('\n');
            verified(diff.len() <= MAX_OUTPUT)?;
        }
        if plan.seed.runtime.is_some()
            || plan.status != crate::Status::AwaitingApproval
            || !Self::available()
        {
            self.verify_history(plan)?;
        } else {
            self.verify(plan, true)?;
        }
        Ok(diff)
    }

    fn candidate(
        &self,
        cwd: &Path,
        plan: &Plan,
        write_root: Option<&Path>,
        guard: &impl Fn() -> Result<()>,
    ) -> Result<Option<Oid>> {
        let gate = plan.gate.as_ref().ok_or(InvoiceError::Conflict)?;
        let tips: Vec<_> = gate
            .sources
            .iter()
            .filter(|source| {
                !plan
                    .seed
                    .graph
                    .nodes
                    .iter()
                    .any(|node| node.needs.contains(&source.task))
            })
            .map(|source| source.sha)
            .collect();
        let Some(candidate) = merge(cwd, &tips, &gate.id.to_string(), write_root, guard)? else {
            return Ok(None);
        };
        let entries = files(cwd, candidate)?;
        verified(entries.iter().map(|(name, _)| name.as_str()).eq(FILES))?;
        for source in &gate.sources {
            read(
                cwd,
                &[
                    "merge-base",
                    "--is-ancestor",
                    &source.sha.to_string(),
                    &candidate.to_string(),
                ],
            )?;
            let bytes = object(
                cwd,
                &format!("{candidate}:{}", file(plan, source.task)),
                "blob",
            )?
            .1;
            verified(numeric(&bytes)? == plan.seed.expected(source.task))?;
        }
        Ok(Some(candidate))
    }

    fn reconstruct(&self, plan: &Plan) -> Result<Option<Oid>> {
        self.validate_metadata()?;
        let gate = plan.gate.as_ref().ok_or(InvoiceError::Conflict)?;
        let mut args = vec![
            "rev-list".to_owned(),
            "--objects".into(),
            "--no-object-names".into(),
            "--max-count=11".into(),
        ];
        args.extend(gate.sources.iter().map(|source| source.sha.to_string()));
        args.push("--".into());
        let reachable = git(&self.path, args, &[], &[0], None)?;
        let ids = reachable
            .trim()?
            .lines()
            .map(Oid::parse)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        verified(
            ids.len() <= 32
                && ids.contains(&gate.base_sha)
                && plan.reviews.iter().all(|r| ids.contains(&r.sha)),
        )?;
        let manifest = &reachable.bytes;
        let metadata = git(
            &self.path,
            ["cat-file", "--batch-check"],
            manifest,
            &[0],
            None,
        )?;
        let mut commits = 0;
        let mut total_bytes = 0;
        let rows: Vec<_> = metadata.trim()?.lines().collect();
        verified(rows.len() == ids.len())?;
        for (row, id) in rows.into_iter().zip(ids) {
            let object = header(row)?;
            verified(object.id == id)?;
            total_bytes += object.size;
            commits += usize::from(object.kind == "commit");
        }
        verified(commits == plan.reviews.len() + 2 && commits <= 10 && total_bytes <= MAX_OUTPUT)?;
        let pack = git(
            &self.path,
            [
                "pack-objects",
                "--stdout",
                "--no-reuse-object",
                "--window=0",
                "--threads=1",
            ],
            manifest,
            &[0],
            None,
        )?;
        let scratch = Builder::new()
            .prefix(".reconcile-")
            .tempdir_in(&self.root)?;
        let path = fs::canonicalize(scratch.path())?;
        read(
            &path,
            &[
                "init",
                "--bare",
                "--template=",
                "--object-format=sha1",
                "-q",
            ],
        )?;
        git(
            &path,
            [
                "index-pack",
                "--stdin",
                "--strict",
                "--threads=1",
                "--max-input-size=65536",
            ],
            &pack.bytes,
            &[0],
            None,
        )?;
        self.candidate(&path, plan, None, &|| Ok(()))
    }

    fn readable(&self, sha: Oid) -> Result<()> {
        self.validate_metadata()?;
        let (commit, _) = object(&self.path, &sha.to_string(), "commit")?;
        verified(commit == sha)?;
        object(&self.path, &format!("{sha}^{{tree}}"), "tree")?;
        verified(
            files(&self.path, sha)?
                .iter()
                .map(|(name, _)| name.as_str())
                .eq(FILES),
        )
    }

    pub(crate) fn integrate(
        &self,
        plan: &Plan,
        owner: bool,
        guard: &impl Fn() -> Result<()>,
    ) -> Result<Publication> {
        self.assert_idle()?;
        match self.destination() {
            Err(InvoiceError::SymbolicRef) => return Ok(Publication::Invalidated),
            Err(error) => return Err(error),
            Ok(Some(sha)) => {
                if owner {
                    return Ok(Publication::Invalidated);
                }
                if self.readable(sha).is_err() {
                    return Ok(Publication::Pending);
                }
                if self.reconstruct(plan)? != Some(sha) {
                    return Ok(Publication::Invalidated);
                }
                return Ok(if self.destination()? == Some(sha) {
                    Publication::Integrated(sha)
                } else {
                    Publication::Pending
                });
            }
            Ok(None) => {}
        }
        if self.verify(plan, true).is_err() {
            return Ok(Publication::Invalidated);
        }
        if !owner {
            return Ok(if self.reconstruct(plan)?.is_none() {
                Publication::Conflict
            } else {
                Publication::Pending
            });
        }
        let Some(sha) = self.candidate(&self.path, plan, Some(&self.root), guard)? else {
            return Ok(Publication::Conflict);
        };
        guard()?;
        let updates = format!(
            "verify refs/heads/main {}\ncreate {} {sha}\nprepare\n",
            plan.seed.base_sha,
            Destination::REF
        );
        commit_reference(&self.path, &self.root, updates.as_bytes(), guard)?;
        Ok(
            if self.readable(sha).is_ok() && self.destination()? == Some(sha) {
                Publication::Integrated(sha)
            } else {
                Publication::Pending
            },
        )
    }
}

// A prepared Git transaction owns the exact base and destination locks. Until
// "commit" is sent, shutdown can abort without creating the private ref.
fn commit_reference(
    cwd: &Path,
    root: &Path,
    preparation: &[u8],
    guard: &impl Fn() -> Result<()>,
) -> Result<()> {
    struct Child(std::process::Child);

    impl Drop for Child {
        fn drop(&mut self) {
            if !matches!(self.0.try_wait(), Ok(Some(_))) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    let replies = tempfile::NamedTempFile::new_in(root)?;
    let writer = replies.reopen()?;
    let mut output = replies.reopen()?;
    let mut command = git_command(cwd, Some(root))?;
    command
        .args(["update-ref", "--no-deref", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(writer)
        .stderr(Stdio::null());
    guard()?;
    let mut child = Child(command.spawn()?);
    let mut input = child.0.stdin.take().ok_or(InvoiceError::Repository)?;
    let deadline = Instant::now() + GIT_TIMEOUT;
    let mut send = |bytes: &[u8], reply: &[u8]| -> Result<()> {
        if Instant::now() >= deadline {
            return Err(InvoiceError::GitTimeout);
        }
        input.write_all(bytes)?;
        let mut received = [0; 16];
        let mut read = 0;
        while read < reply.len() {
            read += output.read(&mut received[read..reply.len()])?;
            verified(reply.starts_with(&received[..read]))?;
            if read == reply.len() {
                return Ok(());
            }
            if let Some(status) = child.0.try_wait()? {
                return Err(if status.code() == Some(75) {
                    InvoiceError::GitBusy
                } else {
                    InvoiceError::Repository
                });
            }
            if Instant::now() >= deadline {
                return Err(InvoiceError::GitTimeout);
            }
            thread::sleep(Duration::from_millis(2));
        }
        Err(InvoiceError::Repository)
    };

    send(b"start\n", b"start: ok\n")?;
    send(preparation, b"prepare: ok\n")?;
    let authorized = guard();
    if authorized.is_ok() {
        send(b"commit\n", b"commit: ok\n")?;
    } else {
        send(b"abort\n", b"abort: ok\n")?;
    }
    drop(input);
    loop {
        if let Some(status) = child.0.try_wait()? {
            verified(status.success())?;
            return authorized;
        }
        if Instant::now() >= deadline {
            return Err(InvoiceError::GitTimeout);
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn clean(path: &Path) -> Result<bool> {
    Ok(read(
        path,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored",
        ],
    )?
    .bytes
    .is_empty())
}

trait NullRecords {
    fn split_terminator_byte(&self) -> impl Iterator<Item = &[u8]>;
}

impl NullRecords for [u8] {
    fn split_terminator_byte(&self) -> impl Iterator<Item = &[u8]> {
        self.strip_suffix(&[0])
            .unwrap_or(self)
            .split(|byte| *byte == 0)
    }
}
