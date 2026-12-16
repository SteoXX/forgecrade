//! Opt-in M0 Labs contract against the actual pinned runtime in private namespaces.

use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::{Child, Command},
};
use tokio_util::sync::CancellationToken;

use crate::{
    DispatchLease, M2Adapter, M2Binding, M2Input, M2Snapshot, OfflineT3Session, ProviderError,
    bundle::PreparedFiles,
    labs::{FixtureKind, LabsObservation, LabsScope, LabsState},
    offline::FixtureProfile,
};

const EXE: &str = "/opt/t3/t3";
const WORKER: &str = "labs_runtime_tests::pinned_m0_labs_review_and_cancellation";
const WORKFLOW: &[u8] = include_bytes!("../data/m0-fixture-workflow.ts");
const MAX_REPLY: u64 = 256_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires verified Linux T3 0.1.16, built ForgeCrade sidecar and Bubblewrap"]
async fn pinned_m0_labs_review_and_cancellation() {
    if env::var_os("FORGECRADE_LABS_WORKER").as_deref() == Some("1".as_ref()) {
        worker().await;
    } else {
        isolate().await;
    }
}

async fn isolate() {
    let source =
        PathBuf::from(env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("path to verified bundle"));
    let binary = env::current_exe().unwrap();
    let sidecar = binary
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("forgecrade-t3-sidecar");
    let cancel = CancellationToken::new();
    let files = PreparedFiles::stage(source, sidecar, &cancel)
        .await
        .unwrap();
    let temp = tempfile::Builder::new()
        .prefix("forgecrade-labs-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let seed = seed_git(&repo).await;
    let binding = original_turn(temp.path(), &repo, &seed, &files, &cancel).await;
    let artifact = temp
        .path()
        .join("t3-runtime/worktrees/repo")
        .join(binding.worktree())
        .join("evidence.txt");
    let evidence = fs::read(&artifact).unwrap();
    assert_eq!(evidence, crate::m2::EVIDENCE);

    let mut child = Command::new("/usr/bin/bwrap");
    child
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
        ])
        .args(["--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin"])
        .args([
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
        ])
        .args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"])
        .args([
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "PATH",
            "/fixture-bin",
        ])
        .args([
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--setenv",
            "LLVM_PROFILE_FILE",
            "/tmp/labs-%p.profraw",
        ])
        .args([
            "--setenv",
            "FORGECRADE_LABS_WORKER",
            "1",
            "--setenv",
            "FORGECRADE_LABS_ROOT",
        ])
        .arg(temp.path())
        .args(["--setenv", "FORGECRADE_LABS_THREAD", binding.thread_id()])
        .args([
            "--setenv",
            "FORGECRADE_LABS_ORIGINAL_RUN",
            binding.runtime_run_id(),
        ])
        .args(["--ro-bind", "/usr/bin/git", "/fixture-bin/git"])
        .arg("--ro-bind")
        .arg(files.bundle_path())
        .arg("/opt/t3")
        .arg("--ro-bind")
        .arg(&binary)
        .arg("/test/labs-runner");
    for (mode, source) in [
        ("--bind", temp.path().join("t3-runtime").as_path()),
        ("--ro-bind", repo.as_path()),
    ] {
        child.arg(mode).arg(source).arg(source);
    }
    child.arg("--chdir").arg(&repo).args([
        "--",
        "/test/labs-runner",
        "--exact",
        WORKER,
        "--ignored",
        "--nocapture",
    ]);
    let output = capture(&mut child, Duration::from_secs(90)).await;
    assert!(
        output.status.success(),
        "isolated Labs worker failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("isolated Labs invariants verified"),
        "worker did not exercise the requested test"
    );
    assert_eq!(
        fs::read(artifact).unwrap(),
        evidence,
        "original evidence changed"
    );
}

async fn seed_git(repo: &Path) -> String {
    let git = |args: &[&str]| {
        let mut command = Command::new("/usr/bin/git");
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/tmp")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(repo)
            .args(args);
        command
    };
    assert!(
        capture(
            &mut git(&["init", "--template=", "-q", "-b", "main"]),
            Duration::from_secs(5)
        )
        .await
        .status
        .success()
    );
    assert!(
        capture(
            &mut git(&[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "seed",
                "--allow-empty"
            ]),
            Duration::from_secs(5),
        )
        .await
        .status
        .success()
    );
    let revision = capture(
        &mut git(&["rev-parse", "--verify", "HEAD"]),
        Duration::from_secs(5),
    )
    .await;
    assert!(revision.status.success());
    String::from_utf8(revision.stdout)
        .unwrap()
        .trim()
        .to_owned()
}

async fn original_turn(
    root: &Path,
    repo: &Path,
    seed: &str,
    files: &PreparedFiles,
    cancel: &CancellationToken,
) -> M2Binding {
    let session = OfflineT3Session::launch_prepared(root, files, cancel, FixtureProfile::M2)
        .await
        .unwrap();
    let worktrees = session.worktrees().to_owned();
    let expected_git = repo.join(".git");
    let runtime = M2Adapter::new(session, root, worktrees, move |proof| {
        let git = |args: &[&str]| {
            use std::process::Command;
            let info = Command::new("/usr/bin/git")
                .env_clear()
                .env("HOME", "/tmp")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(proof.path)
                .args(args)
                .output()
                .map_err(|_| ProviderError::Transport)?;
            if !info.status.success() {
                return Err(ProviderError::Transport);
            }
            Ok(String::from_utf8(info.stdout)
                .map_err(|_| ProviderError::Protocol)?
                .trim()
                .to_owned())
        };
        if git(&["rev-parse", "--verify", "HEAD"])? != proof.sha
            || git(&["symbolic-ref", "--short", "HEAD"])? != proof.branch
            || Path::new(&git(&[
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
            ])?) != expected_git
        {
            return Err(ProviderError::Conflict);
        }
        Ok(())
    })
    .unwrap();
    let base = M2Input::new(seed).unwrap();
    let mut lease = || {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();
        DispatchLease::new(1, u64::try_from(time).unwrap() + 120_000)
    };
    let original = tokio::time::timeout(Duration::from_secs(25), async {
        let mut snapshot = runtime.submit(&base, &mut lease, cancel).await.unwrap();
        loop {
            if let M2Snapshot::Completed(binding) = snapshot {
                return binding;
            }
            assert_ne!(snapshot, M2Snapshot::Failed);
            tokio::time::sleep(Duration::from_millis(100)).await;
            snapshot = runtime.inspect(&base, cancel).await.unwrap();
        }
    })
    .await;
    runtime.into_transport().shutdown().await.unwrap();
    original.expect("original fixture turn did not complete")
}

struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn capture(command: &mut Command, limit: Duration) -> Output {
    let mut process = command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("private command failed to start");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut child_stdout = process.stdout.take().unwrap().take(MAX_REPLY + 1);
    let mut child_stderr = process.stderr.take().unwrap().take(MAX_REPLY + 1);
    let result = tokio::time::timeout(limit, async {
        tokio::try_join!(
            child_stdout.read_to_end(&mut stdout),
            child_stderr.read_to_end(&mut stderr),
        )
        .unwrap();
        assert!(
            stdout.len() as u64 <= MAX_REPLY && stderr.len() as u64 <= MAX_REPLY,
            "private command exceeded output budget"
        );
        process.wait().await.unwrap()
    })
    .await;
    if result.is_err() {
        let _ = process.kill().await;
    }
    Output {
        status: result.expect("private command exceeded time budget"),
        stdout,
        stderr,
    }
}

struct Runtime {
    base: PathBuf,
    child: Child,
}

impl Runtime {
    async fn start(base: &Path) -> Self {
        let mut child = Command::new(EXE)
            .args([
                "serve",
                "--mode=desktop",
                "--host=127.0.0.1",
                "--port=38241",
                "--no-browser",
                "--base-dir",
            ])
            .arg(base)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        for _ in 0..80 {
            assert!(
                child.try_wait().unwrap().is_none(),
                "isolated Labs server stopped early"
            );
            let ready = tokio::time::timeout(Duration::from_secs(1), async {
                let mut stream = TcpStream::connect("127.0.0.1:38241").await?;
                stream
                    .write_all(
                        b"GET / HTTP/1.1\r\nHost: 127.0.0.1:38241\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                let mut status = [0; 12];
                stream.read_exact(&mut status).await?;
                Ok::<_, std::io::Error>(status == *b"HTTP/1.1 200")
            })
            .await;
            if matches!(ready, Ok(Ok(true))) {
                return Self {
                    base: base.to_owned(),
                    child,
                };
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = child.kill().await;
        panic!("private Labs server never became ready");
    }

    async fn stop(mut self) {
        self.child.kill().await.unwrap();
        assert!(
            TcpStream::connect("127.0.0.1:38241").await.is_err(),
            "previous server still reachable"
        );
    }

    async fn command(&self, args: &[&str]) -> Output {
        capture(
            Command::new(EXE)
                .args(args)
                .arg("--base-dir")
                .arg(&self.base),
            Duration::from_secs(12),
        )
        .await
    }

    async fn call(&self, args: &[&str]) -> Vec<u8> {
        let output = self.command(args).await;
        assert!(output.status.success(), "public command failed");
        output.stdout
    }

    async fn show(&self, run: &str, expected: &str) -> Vec<u8> {
        for _ in 0..30 {
            let bytes = self.call(&["workflow", "show", run, "--json"]).await;
            let shape = from_json(&bytes);
            let status = shape["run"]["status"].as_str().unwrap();
            if status == expected || (expected == "cancelled" && status == "canceled") {
                return bytes;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("expected Labs state was not observed");
    }

    async fn start_fixture(&self, kind: FixtureKind, input: &str) -> Vec<u8> {
        self.call(&[
            "workflow",
            "start",
            "forgecrade-m0",
            "--key",
            kind.key(),
            "--input",
            input,
            "--json",
        ])
        .await
    }
}

fn from_json(body: &[u8]) -> Value {
    serde_json::from_slice(body).expect("invalid public JSON response")
}

fn run_id(body: &[u8]) -> String {
    let parsed = from_json(body);
    let id = parsed["run"]["runId"].as_str().unwrap();
    assert!(id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
    id.to_owned()
}

fn install_fixture(base: &Path) {
    let expected = "3a15f23cdfdec8d9b5e005da548038c185306e193f0f2f2fe038c99eb82a2520";
    let actual: String = Sha256::digest(WORKFLOW)
        .into_iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(actual, expected, "legacy workflow input changed");
    let modules = base.join("workflows");
    forgecrade_platform::private_directory()
        .create(&modules)
        .unwrap();
    atomic_file(&modules.join("forgecrade-m0.ts"), WORKFLOW);
    atomic_file(
        &base.join("userdata/settings.json"),
        br#"{"workflowsEnabled":true}"#,
    );
}

fn atomic_file(target: &Path, bytes: &[u8]) {
    let mut staging = tempfile::NamedTempFile::new_in(target.parent().unwrap()).unwrap();
    staging.write_all(bytes).unwrap();
    staging.as_file().sync_all().unwrap();
    staging.persist(target).unwrap();
    File::open(target.parent().unwrap())
        .unwrap()
        .sync_all()
        .unwrap();
}

async fn observe_waiting(
    runtime: &Runtime,
    id: &str,
    scope: &LabsScope,
    previous: Option<&LabsObservation>,
) -> (LabsObservation, Value) {
    let show = runtime.show(id, "waiting").await;
    let list = runtime
        .call(&["workflow", "list", "--status", "waiting", "--json"])
        .await;
    let questions = runtime.call(&["workflow", "questions", "--json"]).await;
    let observed = scope.observe(&list, &show, &questions, previous).unwrap_or_else(|error| {
        let detail = from_json(&show);
        let steps: Vec<_> = detail["steps"].as_array().unwrap().iter().map(|step| {
            (step["name"].clone(), step["status"].clone(), step["attempts"].clone())
        }).collect();
        let questions = from_json(&questions);
        let names: Vec<_> = questions.as_array().unwrap().iter().map(|ask| ask["name"].clone()).collect();
        panic!("waiting Labs scope incompatible ({error}): list={}, steps={steps:?}, questions={names:?}, empty_result={}, previous={}",
            from_json(&list).as_array().unwrap().len(), detail["run"]["result"].is_null(), previous.is_some());
    });
    (observed, from_json(&questions))
}

fn proves_worker_namespace(root: &Path) -> bool {
    if env::current_exe().ok().as_deref() != Some(Path::new("/test/labs-runner"))
        || env::var_os("HOME").as_deref() != Some("/tmp".as_ref())
        || env::var_os("PATH").as_deref() != Some("/fixture-bin".as_ref())
        || Path::new("/home").exists()
        || Path::new("/broker").exists()
        || Path::new("/control").exists()
        || root.parent() != Some(Path::new("/tmp"))
        || !root
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"forgecrade-labs-"))
    {
        return false;
    }
    let Ok(devices) = fs::read_to_string("/proc/net/dev") else {
        return false;
    };
    let networks: Vec<_> = devices
        .lines()
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim()))
        .collect();
    let Ok(mounts) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    let mounted_as = |path: &Path, mode: &str| {
        mounts.lines().any(|entry| {
            let mut fields = entry.split_whitespace();
            fields.nth(4).map(Path::new) == Some(path)
                && fields
                    .next()
                    .is_some_and(|flags| flags.split(',').any(|flag| flag == mode))
        })
    };
    networks == ["lo"]
        && mounted_as(Path::new("/opt/t3"), "ro")
        && mounted_as(Path::new("/test/labs-runner"), "ro")
        && mounted_as(&root.join("repo"), "ro")
        && mounted_as(&root.join("t3-runtime"), "rw")
        && mounted_as(Path::new("/tmp"), "rw")
}

async fn worker() {
    let root = PathBuf::from(env::var_os("FORGECRADE_LABS_ROOT").unwrap());
    assert!(
        proves_worker_namespace(&root),
        "refusing to run Labs outside the private test namespace"
    );
    let thread = env::var("FORGECRADE_LABS_THREAD").unwrap();
    let original_run = env::var("FORGECRADE_LABS_ORIGINAL_RUN").unwrap();
    let base = root.join("t3-runtime");

    let runtime = Runtime::start(&base).await;
    let disabled = runtime.command(&["workflow", "list", "--json"]).await;
    assert!(
        !disabled.status.success()
            && [&disabled.stdout, &disabled.stderr]
                .into_iter()
                .any(|stream| {
                    stream
                        .windows(b"Workflows are off".len())
                        .any(|part| part == b"Workflows are off")
                }),
        "public CLI did not confirm Labs off before the explicit fixture setup"
    );
    let details = from_json(&runtime.call(&["thread", "show", &thread, "--json"]).await);
    assert_eq!(details["thread"]["latestRunId"], original_run);
    assert_eq!(details["thread"]["runCount"], 1);
    runtime.stop().await;
    install_fixture(&base);

    let runtime = Runtime::start(&base).await;
    let payload = json!({"threadId": thread}).to_string();
    let started = runtime.start_fixture(FixtureKind::Review, &payload).await;
    let review_id = run_id(&started);
    let scope = LabsScope::new(FixtureKind::Review, &thread, &review_id).unwrap();
    let (review, review_question) = observe_waiting(&runtime, &review_id, &scope, None).await;
    assert_eq!(review.state(), LabsState::Waiting);
    runtime.stop().await;

    let runtime = Runtime::start(&base).await;
    let (after_restart, questions) =
        observe_waiting(&runtime, &review_id, &scope, Some(&review)).await;
    assert_eq!(
        questions, review_question,
        "pending question changed across restart"
    );
    assert_eq!(after_restart, review);
    let repeated = runtime.start_fixture(FixtureKind::Review, &payload).await;
    scope.verify_start_replay(&started, &repeated).unwrap();
    let list = runtime.call(&["workflow", "list", "--json"]).await;
    assert_eq!(from_json(&list).as_array().unwrap().len(), 1);
    runtime
        .call(&[
            "workflow",
            "signal",
            r#"{"choice":"Record"}"#,
            "--run",
            &review_id,
            "--wait",
            "review",
            "--id",
            "fixture-review-decision",
        ])
        .await;
    let complete = runtime.show(&review_id, "completed").await;
    let questions = runtime.call(&["workflow", "questions", "--json"]).await;
    assert_eq!(
        scope
            .observe(&list, &complete, &questions, Some(&review))
            .expect("completed Labs scope incompatible")
            .state(),
        LabsState::Completed
    );

    let cancel = runtime.start_fixture(FixtureKind::Cancel, &payload).await;
    let cancel_id = run_id(&cancel);
    assert_ne!(cancel_id, review_id);
    let cancel_scope = LabsScope::new(FixtureKind::Cancel, &thread, &cancel_id).unwrap();
    let (pending_cancel, _) = observe_waiting(&runtime, &cancel_id, &cancel_scope, None).await;
    runtime
        .call(&[
            "workflow",
            "cancel",
            &cancel_id,
            "--reason",
            "Synthetic M0 cancel",
            "--json",
        ])
        .await;
    let cancelled = runtime.show(&cancel_id, "cancelled").await;
    let list = runtime
        .call(&["workflow", "list", "--status", "cancelled", "--json"])
        .await;
    let empty = runtime.call(&["workflow", "questions", "--json"]).await;
    assert_eq!(
        cancel_scope
            .observe(&list, &cancelled, &empty, Some(&pending_cancel))
            .unwrap_or_else(|error| {
                let detail = from_json(&cancelled);
                let statuses: Vec<_> = detail["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|step| {
                        (
                            step["name"].clone(),
                            step["status"].clone(),
                            step["attempts"].clone(),
                        )
                    })
                    .collect();
                panic!("cancelled Labs scope incompatible ({error}): steps={statuses:?}");
            })
            .state(),
        LabsState::Cancelled
    );

    let current = from_json(&runtime.call(&["thread", "show", &thread, "--json"]).await);
    assert_eq!(
        current["thread"]["latestRunId"],
        details["thread"]["latestRunId"]
    );
    assert_eq!(current["thread"]["runCount"], details["thread"]["runCount"]);
    assert_eq!(
        current["thread"]["worktreePath"],
        details["thread"]["worktreePath"]
    );
    assert_eq!(current["thread"]["status"], details["thread"]["status"]);
    runtime.stop().await;
    println!("isolated Labs invariants verified");
}
