//! Exercises the real GTK/WebKit window and the persisted Atlas Toy receipt.
#![cfg(target_os = "linux")]

use forgecrade_application::{Client, TaskTransition};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

type TestResult<T> = Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(12);

#[test]
#[ignore = "requires Linux WebKitGTK, GTK3, Xvfb, xauth, xdotool and Git"]
fn native_atlas_approval() -> TestResult<()> {
    let arena = tempfile::tempdir()?;
    let display = IsolatedDisplay::start(arena.path())?;
    let mut desktop = Desktop::start(&display, arena.path())?;
    let journal = desktop.state.join("forgecrade.sqlite");
    let window = wait_for(
        "mapped ForgeCrade window and private SQLite journal",
        || {
            desktop.running()?;
            if !journal.is_file() {
                return Ok(None);
            }
            display.visible_window(desktop.child.id(), "^Forgecrade$")
        },
    )?;
    display.check_geometry(window)?;

    // Let WebKit attach the first interactive render, as in mapped().
    thread::sleep(Duration::from_secs(1));
    // These clicks address the native window at its fixed 1280 × 820 logical size.
    // The title and process predicates above and the geometry check fence the coordinates.
    wait_for_stage_after(&mut desktop, &journal, "registered", || {
        display.click(window, 403, 34)?; // Fixture
        display.click(window, 230, 99)?; // Atlas Toy
        display.click(window, 503, 405) // Registra Atlas Toy
    })?;

    wait_for_stage_after(&mut desktop, &journal, "awaiting_approval", || {
        display.click(window, 470, 409) // Avvia il task
    })?;

    display.click(window, 510, 701)?; // Approva risultato
    let modal = wait_for("GTK confirmation for the Atlas approval", || {
        desktop.running()?;
        display.visible_window(desktop.child.id(), "^Approva risultato$")
    })?;
    assert_ne!(
        window, modal,
        "approval must require a separate native dialog"
    );
    assert_eq!(
        stage(&journal, Instant::now() + WAIT)?.as_deref(),
        Some("awaiting_approval"),
        "showing the confirmation alone must leave the approval unconsumed"
    );

    display.focus_and_key(modal, "alt+y")?;
    wait_for_stage(&mut desktop, &journal, "approved")?;

    // Xvfb has no window manager. Terminate our child after its verified durable
    // decision and re-open the same private state through the application API.
    desktop.stop()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = Client::open_at(desktop.state.clone()).await?;
        let state = client.task_view().await?;
        assert_eq!(state.events.len(), 6, "each Atlas transition occurs once");
        let (Some(offer), Some(decision)) = (state.events.get(4), state.events.get(5)) else {
            return Err(io::Error::other("missing approval sequence").into());
        };
        let TaskTransition::AwaitingApproval { gate, diff } = &offer.transition else {
            return Err(io::Error::other("missing offered approval").into());
        };
        assert!(
            diff.contains("+forgecrade") && diff.contains("evidence.txt"),
            "the journal must contain the synthetic evidence reviewed in the window"
        );
        assert!(
            matches!(&decision.transition,
                TaskTransition::Approved { approval_id, .. } if *approval_id == gate.id),
            "the durable decision must consume the exact offered gate"
        );
        Ok(())
    })
}

struct IsolatedDisplay {
    runner: Child,
    auth: PathBuf,
    display: String,
}

impl IsolatedDisplay {
    fn start(root: &Path) -> TestResult<Self> {
        let auth = root.join("Xauthority");
        let mut runner = command("xvfb-run")
            .args([
                "-a",
                "-n",
                "100",
                "-s",
                "-screen 0 1600x1000x24 -dpi 96",
                "-f",
            ])
            .arg(&auth)
            .args([
                "/bin/sh",
                "-eu",
                "-c",
                "printf '%s\n' \"$DISPLAY\"; IFS= read -r unused || :",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| io::Error::new(error.kind(), "cannot start isolated xvfb-run"))?;

        let Some(stdout) = runner.stdout.take() else {
            return Err(io::Error::other("missing xvfb-run readiness pipe").into());
        };
        // Keep stdin open until the test finishes. xvfb-run then tears down its
        // own server and removes its authorization cookie from the private file.
        let mut server = Self {
            runner,
            auth,
            display: String::new(),
        };
        let (complete, ready) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut line = String::new();
            let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
            let _ = complete.send(result);
        });
        let receipt = ready.recv_timeout(WAIT)??;
        let display = receipt.trim();
        let private_number = display
            .strip_prefix(':')
            .and_then(|value| value.parse::<u16>().ok())
            .filter(|number| *number >= 100);
        let already_inherited = env::var("DISPLAY")
            .ok()
            .is_some_and(|value| value.split('.').next() == Some(display));
        if private_number.is_none()
            || already_inherited
            || !fs::metadata(&server.auth).is_ok_and(|metadata| metadata.len() > 0)
        {
            return Err(io::Error::other("refusing input without a private Xvfb display").into());
        }
        server.display = display.to_owned();
        Ok(server)
    }

    fn on_display(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = command(program);
        command
            .env("DISPLAY", &self.display)
            .env("XAUTHORITY", &self.auth)
            .env("GDK_BACKEND", "x11")
            .env("GDK_SCALE", "1")
            .env("GDK_DPI_SCALE", "1");
        command
    }

    fn xdotool(&self, args: &[&str]) -> TestResult<Output> {
        let mut child = self
            .on_display("xdotool")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| io::Error::new(error.kind(), "cannot run xdotool"))?;
        if let Err(error) = wait_for("xdotool operation on the isolated display", || {
            Ok(child.try_wait()?)
        }) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(child.wait_with_output()?)
    }

    fn visible_window(&self, pid: u32, title: &str) -> TestResult<Option<u32>> {
        let search = || {
            self.xdotool(&[
                "search",
                "--all",
                "--onlyvisible",
                "--pid",
                &pid.to_string(),
                "--name",
                title,
            ])
        };
        let mut output = search()?;
        // A transient GTK child can disappear while XQueryTree walks it.
        // Repeat the query once, never the activating key or the dispatch.
        if !output.status.success() && !output.stderr.is_empty() {
            thread::sleep(Duration::from_millis(100));
            output = search()?;
        }
        if !output.status.success() {
            if output.status.code() == Some(1) && output.stderr.is_empty() {
                return Ok(None);
            }
            return Err(io::Error::other("xdotool could not query the isolated display").into());
        }
        let windows = std::str::from_utf8(&output.stdout)?;
        let mut ids = windows.lines();
        let id = ids
            .next()
            .ok_or_else(|| io::Error::other("missing window ID"))?;
        if ids.next().is_some() {
            return Err(io::Error::other("expected exactly one matching fixture window").into());
        }
        Ok(Some(id.parse()?))
    }

    fn check_geometry(&self, window: u32) -> TestResult<()> {
        let output = self.xdotool(&["getwindowgeometry", "--shell", &window.to_string()])?;
        let geometry = std::str::from_utf8(&output.stdout)?;
        if !output.status.success()
            || !geometry.lines().any(|line| line == "WIDTH=1280")
            || !geometry.lines().any(|line| line == "HEIGHT=820")
        {
            return Err(io::Error::other("unexpected desktop fixture geometry").into());
        }
        Ok(())
    }

    fn click(&self, window: u32, x: u16, y: u16) -> TestResult<()> {
        let output = self.xdotool(&[
            "mousemove",
            "--window",
            &window.to_string(),
            &x.to_string(),
            &y.to_string(),
            "sleep",
            "0.20",
            "click",
            "1",
        ])?;
        if output.status.success() {
            Ok(())
        } else {
            Err(io::Error::other("failed to click the isolated fixture window").into())
        }
    }

    fn focus_and_key(&self, window: u32, key: &str) -> TestResult<()> {
        let output = self.xdotool(&[
            "windowfocus",
            "--sync",
            &window.to_string(),
            "key",
            "--clearmodifiers",
            key,
        ])?;
        if output.status.success() {
            Ok(())
        } else {
            Err(io::Error::other("failed to use the isolated GTK dialog").into())
        }
    }
}

impl Drop for IsolatedDisplay {
    fn drop(&mut self) {
        drop(self.runner.stdin.take());
        for _ in 0..100 {
            if self.runner.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.runner.kill();
        let _ = self.runner.wait();
    }
}

struct Desktop {
    child: Child,
    state: PathBuf,
}

impl Desktop {
    fn start(display: &IsolatedDisplay, root: &Path) -> TestResult<Self> {
        Self::launch(display, root, None)
    }

    fn launch(display: &IsolatedDisplay, root: &Path, probe: Option<&str>) -> TestResult<Self> {
        let state = root.join("data/forgecrade/state");
        let mut directories = fs::DirBuilder::new();
        directories.recursive(true).mode(0o700);
        for path in [
            state.clone(),
            root.join("config"),
            root.join("cache"),
            root.join("runtime"),
        ] {
            directories.create(path)?;
        }
        let binary = Path::new(env!("CARGO_BIN_EXE_forgecrade"));
        let mut command = if let Some(scenario) = probe {
            let path = binary.with_file_name("examples").join("native_probe");
            let local = root.join("native_probe");
            let mut probe = display.on_display(if scenario == "consent" && local.is_file() {
                local
            } else {
                path
            });
            probe.arg(scenario);
            probe
        } else {
            display.on_display(binary)
        };
        let child = command
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_RUNTIME_DIR", root.join("runtime"))
            .current_dir(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self { child, state })
    }

    fn running(&mut self) -> TestResult<()> {
        if self.child.try_wait()?.is_some() {
            return Err(io::Error::other("desktop exited before the fixture completed").into());
        }
        Ok(())
    }

    fn stop(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        self.child.wait()?;
        Ok(())
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_clear().env("LC_ALL", "C");
    for key in ["PATH", "LD_LIBRARY_PATH"] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    command
}

fn wait_for<T>(
    label: &str,
    mut observation: impl FnMut() -> TestResult<Option<T>>,
) -> TestResult<T> {
    wait_until(label, Instant::now() + WAIT, |_| observation())
}

fn wait_until<T>(
    label: &str,
    deadline: Instant,
    mut observation: impl FnMut(Instant) -> TestResult<Option<T>>,
) -> TestResult<T> {
    while Instant::now() < deadline {
        if let Some(value) = observation(deadline)? {
            return Ok(value);
        }
        thread::sleep(
            Duration::from_millis(50).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, format!("waiting for {label}")).into())
}

// Retry the SELECT alone. Neither a UI action nor a transaction with side
// effects belongs inside this closure.
fn observe_sqlite<T>(
    path: &Path,
    deadline: Instant,
    mut select: impl FnMut(&Connection) -> rusqlite::Result<T>,
) -> TestResult<T> {
    while Instant::now() < deadline {
        let read =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).and_then(|db| {
                db.busy_timeout(Duration::ZERO)?;
                select(&db)
            });
        match read {
            Ok(value) => return Ok(value),
            Err(error)
                if matches!(
                    error.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                ) =>
            {
                thread::sleep(
                    Duration::from_millis(20)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "SQLite observation remained busy").into())
}

fn stage(database: &Path, deadline: Instant) -> TestResult<Option<String>> {
    observe_sqlite(database, deadline, |sqlite| {
        sqlite.query_row(
            "SELECT json_extract(body, '$.status') FROM task_events ORDER BY sequence DESC LIMIT 1",
            [],
            |row| row.get(0),
        ).optional()
    })
}

fn wait_for_stage(desktop: &mut Desktop, journal: &Path, expected: &str) -> TestResult<()> {
    wait_for_stage_after(desktop, journal, expected, || Ok(()))
}

fn wait_for_stage_after(
    desktop: &mut Desktop,
    journal: &Path,
    expected: &str,
    action: impl FnOnce() -> TestResult<()>,
) -> TestResult<()> {
    let deadline = Instant::now() + WAIT;
    desktop.running()?;
    action()?;
    wait_until(expected, deadline, |end| {
        desktop.running()?;
        Ok((stage(journal, end)?.as_deref() == Some(expected)).then_some(()))
    })
}

#[test]
fn sqlite_observation_retries_only_contention_within_original_deadline() -> TestResult<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("observation.db");
    let writer = Connection::open(&path)?;
    writer.execute_batch(
        "CREATE TABLE sample(value INTEGER); INSERT INTO sample VALUES (42); BEGIN EXCLUSIVE",
    )?;
    let short = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        writer.execute_batch("ROLLBACK").unwrap();
        writer
    });
    let query =
        |db: &Connection| db.query_row("SELECT value FROM sample", [], |row| row.get::<_, i64>(0));
    assert_eq!(observe_sqlite(&path, Instant::now() + WAIT, query)?, 42);
    let writer = short.join().unwrap();
    writer.execute_batch("BEGIN EXCLUSIVE")?;
    let end = Instant::now() + Duration::from_millis(90);
    let err = observe_sqlite(&path, end, query).unwrap_err();
    assert_eq!(
        err.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(Instant::now() >= end);
    writer.execute_batch("ROLLBACK")?;
    let mut reads = 0;
    let err = observe_sqlite(&path, Instant::now() + WAIT, |db| {
        reads += 1;
        db.query_row("SELECT value FROM absent", [], |r| r.get::<_, i64>(0))
    })
    .unwrap_err();
    assert!(err.is::<rusqlite::Error>());
    assert_eq!(reads, 1);
    Ok(())
}

fn git_at(path: &Path, args: &[&str]) -> TestResult<String> {
    let output = command("/usr/bin/git")
        .current_dir(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("synthetic Git operation failed").into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

async fn prepare_text(
    root: &Path,
    require_checks: bool,
) -> TestResult<forgecrade_application::ProjectView> {
    prepare_text_request(root, require_checks, false).await
}

async fn prepare_text_request(
    root: &Path,
    require_checks: bool,
    trim: bool,
) -> TestResult<forgecrade_application::ProjectView> {
    use forgecrade_application::{Command as Action, IntakeRequest, Priority, Profile};
    let repo = root.join("Testo");
    fs::create_dir(&repo)?;
    git_at(&repo, &["init", "--template=", "-b", "main"])?;
    fs::write(
        repo.join("index.mjs"),
        "export function format(value) { return value }\n",
    )?;
    fs::write(
        repo.join("index.test.mjs"),
        "// Add regression tests here.\n",
    )?;
    git_at(&repo, &["add", "index.mjs", "index.test.mjs"])?;
    git_at(&repo, &["commit", "-m", "fixture"])?;
    let client = Client::open_at(root.join("data/forgecrade/state")).await?;
    let project = client
        .execute(Action::Register(repo))
        .await?
        .selected
        .ok_or("registration")?;
    let configured = client
        .execute_for(&project, Action::Configure(Profile::Test))
        .await?;
    if require_checks {
        assert!(configured.checks_available);
    }
    let head = &configured.branches[0];
    let mut request = IntakeRequest {
        branch: head.branch.clone(), sha: head.sha, profile: Profile::Test,
        request: "Per le etichette della biblioteca togli gli spazi esterni e converti il testo in minuscolo.".into(),
        criteria: r#""  LuNa  BLU " → "luna  blu""#.into(), question: String::new(),
        priority: Priority::Normal, seconds: 15,
    };
    if trim {
        request.request = "Per le etichette della biblioteca togli gli spazi esterni.".into();
        request.criteria = r#""  LuNa  BLU " → "LuNa  BLU""#.into();
    }
    Ok(client
        .execute_for(
            &configured.selected.ok_or("configuration")?,
            Action::Start(request),
        )
        .await?
        .selected
        .ok_or("intake")?)
}

fn mapped(display: &IsolatedDisplay, desktop: &mut Desktop) -> TestResult<u32> {
    let window = wait_for("desktop session", || {
        desktop.running()?;
        display.visible_window(desktop.child.id(), "^Forgecrade$")
    })?;
    display.check_geometry(window)?;
    // Native mapping precedes WebKit's first interactive render.
    thread::sleep(Duration::from_secs(1));
    Ok(window)
}

fn latest_text(desktop: &mut Desktop, deadline: Instant) -> TestResult<String> {
    desktop.running()?;
    observe_sqlite(&desktop.state.join("forgecrade.sqlite"), deadline, |db| {
        db.query_row("SELECT COALESCE(json_extract(body,'$.step.reason'),json_extract(body,'$.step.kind'),json_extract(body,'$.action')) FROM project_events ORDER BY version DESC LIMIT 1", [], |row| row.get(0))
    })
}

fn text_case(cancel: bool) -> TestResult<()> {
    use forgecrade_application::{
        ApprovalPhase, Command as Action, ProjectEventKind, WorkHold, work_ref,
    };
    let arena = tempfile::tempdir()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let project = runtime.block_on(prepare_text(arena.path(), true))?;
    let run = project.runs[0].id;
    let repo = arena.path().join("Testo");
    let display = IsolatedDisplay::start(arena.path())?;
    let mut desktop = Desktop::start(&display, arena.path())?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 99, 180)?;
    thread::sleep(Duration::from_millis(500));
    display.focus_and_key(window, "End")?;
    display.click(window, 395, 560)?;
    for key in ["Tab", "space", "Tab", "Return"] {
        display.focus_and_key(window, key)?;
    }
    wait_until("durable suggestion", Instant::now() + WAIT, |end| {
        Ok((latest_text(&mut desktop, end)? == "suggested").then_some(()))
    })?;
    thread::sleep(Duration::from_millis(250));
    display.focus_and_key(window, "End")?;
    display.click(window, 410, 612)?;
    if cancel {
        wait_until("stop acknowledgement", Instant::now() + WAIT, |end| {
            match latest_text(&mut desktop, end)?.as_str() {
                "stopped" => return Ok(Some(())),
                "stopping" => return Ok(None),
                _ => {}
            }
            display.focus_and_key(window, "End")?;
            for y in [430, 366, 302, 494, 558] {
                display.click(window, 404, y)?;
                if matches!(
                    latest_text(&mut desktop, end)?.as_str(),
                    "stopping" | "stopped"
                ) {
                    break;
                }
            }
            Ok(None)
        })?;
    } else {
        wait_until("candidate gate", Instant::now() + WAIT, |end| {
            Ok((latest_text(&mut desktop, end)? == "gate").then_some(()))
        })?;
        thread::sleep(Duration::from_secs(2));
        desktop.stop()?;
        let marker = desktop
            .state
            .join("workflows")
            .join(run.as_str())
            .join("repo/.git/forgecrade-owner-v1");
        let saved = marker.with_extension("synthetic-owner");
        fs::rename(&marker, &saved)?;
        let mut history = Desktop::launch(&display, arena.path(), Some("history"))?;
        let window = mapped(&display, &mut history)?;
        display.click(window, 99, 180)?;
        observed(&mut history, arena.path(), "historical")?;
        assert_eq!(latest_text(&mut history, Instant::now() + WAIT)?, "gate");
        assert!(!marker.exists());
        history.stop()?;
        fs::rename(saved, marker)?;
        desktop = Desktop::start(&display, arena.path())?;
        let window = mapped(&display, &mut desktop)?;
        display.click(window, 99, 180)?;
        thread::sleep(Duration::from_secs(2));
        display.focus_and_key(window, "End")?;
        display.click(window, 411, 171)?;
        thread::sleep(Duration::from_secs(2));
        let dialog = wait_for("verified approval dialog", || {
            desktop.running()?;
            if let Some(dialog) =
                display.visible_window(desktop.child.id(), "^Integra nella ref locale$")?
            {
                return Ok(Some(dialog));
            }
            display.focus_and_key(window, "End")?;
            display.click(window, 404, 224)?;
            Ok(None)
        })?;
        // Fail exactly the confirmation write in this disposable database.
        // Leave the decision, the Git effect and the production recovery path intact.
        let db = Connection::open(desktop.state.join("forgecrade.sqlite"))?;
        db.execute_batch(
            "CREATE TRIGGER defer_delivery BEFORE INSERT ON project_events
            WHEN json_extract(NEW.body,'$.step.kind')='delivered'
            BEGIN SELECT RAISE(FAIL,'confirmation unavailable'); END;",
        )?;
        display.focus_and_key(dialog, "alt+y")?;
        let reference = repo.join(".git").join(work_ref(run));
        wait_for("private delivery", || {
            desktop.running()?;
            Ok(reference.is_file().then_some(()))
        })?;
    }
    desktop.stop()?;
    if !cancel {
        let db = Connection::open(desktop.state.join("forgecrade.sqlite"))?;
        let delivered: i64 = db.query_row("SELECT count(*) FROM project_events WHERE json_extract(body,'$.step.kind')='delivered'", [], |row| row.get(0))?;
        assert_eq!(delivered, 0);
        db.execute_batch("DROP TRIGGER defer_delivery")?;
    }
    let mut reopened = Desktop::start(&display, arena.path())?;
    let window = mapped(&display, &mut reopened)?;
    display.click(window, 99, 180)?;
    wait_until(
        "terminal journal after restart",
        Instant::now() + WAIT,
        |end| {
            let expected = if cancel { "stopped" } else { "delivered" };
            Ok((latest_text(&mut reopened, end)? == expected).then_some(()))
        },
    )?;
    reopened.stop()?;
    let view = runtime
        .block_on(async {
            Client::open_at(desktop.state.clone())
                .await?
                .execute(Action::Select(project.id))
                .await
        })?
        .selected
        .ok_or("selection")?;
    for kind in [
        ProjectEventKind::Suggest,
        ProjectEventKind::Launch,
        if cancel {
            ProjectEventKind::Pause
        } else {
            ProjectEventKind::Decide
        },
    ] {
        assert_eq!(
            view.audit.iter().filter(|event| event.kind == kind).count(),
            1
        );
    }
    let flow = view.runs[0].workflow.as_ref().ok_or("workflow")?;
    let references = git_at(
        &repo,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/forgecrade/private",
        ],
    )?;
    if cancel {
        assert_eq!(flow.reason(), Some(WorkHold::Stopped));
        assert!(references.is_empty());
    } else {
        let ApprovalPhase::Delivered(gate) = flow.phase else {
            return Err("delivery".into());
        };
        assert_eq!(references, gate.candidate.as_str());
    }
    assert_eq!(
        git_at(&repo, &["rev-parse", "HEAD"])?,
        project.runs[0].sha().as_str()
    );
    Ok(())
}

#[test]
#[ignore = "requires the Linux Text sandbox and private Xvfb"]
fn sandbox_text_suggestion_delivery_and_restart() -> TestResult<()> {
    text_case(false)
}

#[test]
#[ignore = "requires the Linux Text sandbox and private Xvfb"]
fn sandbox_text_suggestion_cancellation() -> TestResult<()> {
    text_case(true)
}

#[test]
#[ignore = "requires the Linux Minutes sandbox and private Xvfb"]
fn sandbox_minutes_review_is_observational_after_restart() -> TestResult<()> {
    use forgecrade_application::{MinutesStatus, minutes_profile::Minutes};
    let arena = tempfile::tempdir()?;
    let display = IsolatedDisplay::start(arena.path())?;
    let mut desktop = Desktop::start(&display, arena.path())?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 403, 34)?;
    display.click(window, 476, 99)?;
    display.click(window, 147, 452)?;
    let root = desktop.state.join("minutes");
    let minutes = Minutes::open(&root)?;
    wait_for("registered Minutes", || {
        Ok((minutes.view().status == MinutesStatus::Registered).then_some(()))
    })?;
    display.click(window, 163, 515)?;
    let ready = wait_for("reviewed Minutes", || {
        desktop.running()?;
        let view = minutes.view();
        Ok((view.status == MinutesStatus::Review).then_some(view))
    })?;
    desktop.stop()?;
    let journal = root.join("rust-journal-v1.json");
    let before = fs::read(&journal)?;
    let mut reopened = Desktop::start(&display, arena.path())?;
    let window = mapped(&display, &mut reopened)?;
    display.click(window, 403, 34)?;
    display.click(window, 476, 99)?;
    thread::sleep(Duration::from_secs(1));
    display.click(window, 152, 571)?;
    display.focus_and_key(window, "Tab")?;
    display.focus_and_key(window, "Return")?;
    let modal = wait_for("Minutes approval dialog", || {
        display.visible_window(reopened.child.id(), "^Approva consegna locale$")
    })?;
    display.focus_and_key(modal, "Escape")?;
    reopened.stop()?;
    assert_eq!(fs::read(journal)?, before);
    assert_eq!(minutes.view(), ready);
    assert!(
        !root
            .join("repo/.git/refs/forgecrade/private/minutes")
            .exists()
    );
    Ok(())
}

fn observed(desktop: &mut Desktop, root: &Path, stage: &str) -> TestResult<()> {
    wait_for(stage, || {
        desktop.running()?;
        Ok(root.join(stage).is_file().then_some(()))
    })
}

#[test]
#[ignore = "requires the Linux sandbox, private Xvfb and the native_probe example"]
fn sandbox_catalog_lost_response_reopens_the_same_delivery() -> TestResult<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let mut trial = runtime.block_on(forgecrade_pilot::CatalogWindow::prepare())?;
    let arena = trial.directory().to_path_buf();
    let root = arena.as_path();
    let display = IsolatedDisplay::start(root)?;
    let mut desktop = Desktop::launch(&display, root, Some("catalog-loss"))?;
    let window = mapped(&display, &mut desktop)?;
    observed(&mut desktop, root, "register-library")?;
    display.focus_and_key(window, "Return")?;
    let title = "^Scegli la cartella Git";
    let dialog = wait_for("registration chooser", || {
        display.visible_window(desktop.child.id(), title)
    })?;
    select_directory(
        &display,
        dialog,
        desktop.child.id(),
        title,
        &root.join("projects/Library"),
    )?;
    for stage in [
        "save-library",
        "start-library",
        "compose-library",
        "launch-library",
    ] {
        observed(&mut desktop, root, stage)?;
        display.focus_and_key(window, "Return")?;
    }
    observed(&mut desktop, root, "review")?;
    trial.observe_gate()?;
    display.focus_and_key(window, "Return")?;
    let dialog = wait_for("Catalog decision dialog", || {
        display.visible_window(desktop.child.id(), "^Integra nella ref locale$")
    })?;
    display.focus_and_key(dialog, "alt+y")?;
    observed(&mut desktop, root, "lost")?;
    observed(&mut desktop, root, "uncertain")?;
    desktop.stop()?;
    fs::remove_file(root.join("retry")).ok();
    let mut reopened = Desktop::launch(&display, root, Some("catalog-restart"))?;
    let window = mapped(&display, &mut reopened)?;
    observed(&mut reopened, root, "retry")?;
    display.focus_and_key(window, "Return")?;
    observed(&mut reopened, root, "recovered")?;
    wait_for("Catalog receipt acknowledgement", || {
        reopened.running()?;
        Ok((!root
            .join("state")
            .read_dir()?
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("window-")))
        .then_some(()))
    })?;
    reopened.stop()?;
    runtime.block_on(trial.verify())?;
    Ok(())
}

#[test]
#[ignore = "requires Linux sandbox, private Xvfb and native_probe"]
fn sandbox_minutes_gate_tracks_focus_expiry_and_drift() -> TestResult<()> {
    use forgecrade_application::{APPROVAL_LIFETIME_MS, MinutesStatus, minutes_profile::Minutes};
    let runtime = tokio::runtime::Runtime::new()?;
    for scenario in ["withdrawn", "outside", "expired", "approve"] {
        let arena = tempfile::tempdir()?;
        let display = IsolatedDisplay::start(arena.path())?;
        let root = arena.path().join("data/forgecrade/state/minutes");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        let minutes = Minutes::open(&root)?;
        let project = minutes.register()?.project.ok_or("registration")?;
        let ready = runtime.block_on(minutes.start(project, Default::default()))?;
        let gate = ready.gate.ok_or("review")?;
        let journal = root.join("rust-journal-v1.json");
        if scenario == "expired" {
            let at = i64::try_from(gate.expires_at - 2 * APPROVAL_LIFETIME_MS + 8000)?;
            let db = Connection::open_in_memory()?;
            let shortened: String = db.query_row(
                "SELECT json_set(?1,'$.events[0].at',?2,'$.events[1].at',?3)",
                rusqlite::params![fs::read_to_string(&journal)?, at - 100, at],
                |row| row.get(0),
            )?;
            fs::write(&journal, shortened)?;
            assert_eq!(minutes.view().status, MinutesStatus::Review);
        }
        let before = fs::read(&journal)?;
        let mut desktop = Desktop::launch(&display, arena.path(), Some("minutes"))?;
        let window = mapped(&display, &mut desktop)?;
        display.click(window, 403, 34)?;
        display.click(window, 476, 99)?;
        thread::sleep(Duration::from_secs(1));
        display.click(window, 152, 571)?;
        if scenario != "outside" {
            display.focus_and_key(window, "Tab")?;
        }
        if scenario == "approve" {
            display.focus_and_key(window, "Return")?;
            let modal = wait_for("Minutes approval dialog", || {
                display.visible_window(desktop.child.id(), "^Approva consegna locale$")
            })?;
            display.focus_and_key(modal, "alt+y")?;
            wait_for("confirmed Minutes delivery", || {
                Ok((minutes.view().status == MinutesStatus::Delivered).then_some(()))
            })?;
            assert_eq!(
                git_at(
                    &root.join("repo"),
                    &["rev-parse", "refs/forgecrade/private/minutes"]
                )?,
                gate.candidate.as_str()
            );
        } else {
            if scenario != "expired" {
                fs::write(root.join("repo/format.mjs"), "// Changed local draft")?;
            }
            observed(&mut desktop, arena.path(), scenario)?;
            if scenario == "expired" {
                display.focus_and_key(window, "Tab")?;
                observed(&mut desktop, arena.path(), "advanced")?;
            }
            assert_eq!(fs::read(&journal)?, before);
            assert_eq!(minutes.view().evidence, ready.evidence);
            assert!(minutes.view().gate.is_none());
            assert!(
                !root
                    .join("repo/.git/refs/forgecrade/private/minutes")
                    .exists()
            );
        }
        desktop.stop()?;
    }
    Ok(())
}

#[test]
#[ignore = "requires private Xvfb and native_probe"]
fn native_planner_recovery() -> TestResult<()> {
    use forgecrade_application::*;
    let runtime = tokio::runtime::Runtime::new()?;
    for (issue, stage) in [
        (Some(PlanningIssue::Quota), "quota"),
        (Some(PlanningIssue::RateLimit), "limited"),
        (None, "cancel"),
    ] {
        let arena = tempfile::tempdir()?;
        let root = arena.path();
        let view = runtime.block_on(prepare_text(root, false))?;
        let state = root.join("data/forgecrade/state");
        let mut store = forgecrade_persistence::Store::open(&state.join("forgecrade.sqlite"))?;
        let entry = store.projects()?.remove(0);
        let run = &view.runs[0];
        let id = AttemptId::new();
        let mut request = ProjectAction::Suggest {
            scope: CommandScope {
                project: view.id,
                key: OperationId::new(),
                version: view.version,
            },
            run: run.id,
            sha: run.sha,
            files: SuggestionFiles,
            mode: WorkMode::T3,
            reservation: None,
        };
        let version = PlanningVersion::Two;
        let context = planner_context(&entry, run, &request, version)?;
        if let ProjectAction::Suggest { reservation, .. } = &mut request {
            *reservation = Some(Reservation::new(id, 123, context, version));
        }
        let digest = entry.root.ok_or("registration")?;
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis()
            .try_into()?;
        store.append_project_event(digest, &request, at)?;
        if let Some(issue) = issue {
            store.append_project_event(
                digest,
                &ProjectAction::Suggested {
                    project: view.id,
                    run: run.id,
                    observation: SuggestionObservation {
                        id,
                        token: 123,
                        context,
                        verified_at: Some(at),
                        result: SuggestionResult::Issue { issue },
                    },
                },
                at,
            )?;
        }
        drop(store);
        let display = IsolatedDisplay::start(root)?;
        let mut desktop = Desktop::launch(&display, root, Some("planning"))?;
        let window = mapped(&display, &mut desktop)?;
        display.click(window, 99, 180)?;
        observed(&mut desktop, root, stage)?;
        if issue.is_none() {
            display.focus_and_key(window, "Return")?;
            observed(&mut desktop, root, "cancelled")?;
        }
        desktop.stop()?;
        assert!(
            !state
                .join(format!("forgecrade.sqlite.suggest-{id}.json"))
                .exists()
        );
        let client = runtime.block_on(Client::open_at(state))?;
        let after = runtime
            .block_on(client.execute(Command::Select(view.id)))?
            .selected
            .ok_or("selection")?;
        assert_eq!(after.version, view.version + 2);
        let plan = after.runs[0].planning.as_ref().ok_or("reservation")?;
        assert_eq!(plan.reservation.id, id);
        assert_eq!(plan.issue, issue.or(Some(PlanningIssue::Cancelled)));
    }
    Ok(())
}

#[test]
#[ignore = "requires private Xvfb and native_probe"]
fn native_inert_restore() -> TestResult<()> {
    let arena = tempfile::tempdir()?;
    let root = arena.path();
    let state = root.join("data/forgecrade/state");
    let runtime = tokio::runtime::Runtime::new()?;
    let client = runtime.block_on(Client::open_at(state.clone()))?;
    let before = runtime.block_on(client.atlas())?;
    drop(client);
    let display = IsolatedDisplay::start(root)?;
    let mut desktop = Desktop::launch(&display, root, Some("restore"))?;
    let window = mapped(&display, &mut desktop)?;
    for stage in ["archive", "restore"] {
        observed(&mut desktop, root, stage)?;
        display.focus_and_key(window, "Return")?;
    }
    observed(&mut desktop, root, "restored")?;
    desktop.stop()?;
    let copies = fs::read_dir(state.join("restored"))?.collect::<io::Result<Vec<_>>>()?;
    assert_eq!(copies.len(), 1);
    let copy = copies[0].path();
    assert!(copy.join("HISTORY.json").is_file());
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o700))?;
    assert!(copy.join(forgecrade_platform::HISTORY_FENCE).is_file());
    let names = || -> io::Result<std::collections::BTreeSet<_>> {
        fs::read_dir(&copy)?
            .map(|e| e.map(|e| e.file_name()))
            .collect()
    };
    let files = names()?;
    assert!(matches!(
        runtime.block_on(Client::open_at(copy.clone())),
        Err(forgecrade_application::AppError::HistoricalState)
    ));
    assert_eq!(names()?, files);
    assert!(!copy.join("desktop.lock").exists());
    let client = runtime.block_on(Client::open_at(state))?;
    assert_eq!(runtime.block_on(client.atlas_workspace())?, before);
    Ok(())
}

#[test]
#[ignore = "requires private Xvfb and native_probe"]
fn native_atlas_expiry_preserves_keyboard_position() -> TestResult<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    for outside in [false, true] {
        let arena = tempfile::tempdir()?;
        let root = arena.path();
        let display = IsolatedDisplay::start(root)?;
        let state = root.join("data/forgecrade/state");
        let client = runtime.block_on(Client::open_at(state.clone()))?;
        let registered = runtime.block_on(client.task_register())?;
        let TaskTransition::Registered { base_sha, .. } = registered.events[0].transition else {
            return Err("registration".into());
        };
        let ready = runtime.block_on(client.task_start(base_sha))?;
        let TaskTransition::AwaitingApproval { gate, .. } = &ready.events[4].transition else {
            return Err("review".into());
        };
        drop(client);
        // Replay the historical timeline into a fresh append-only store.
        let shift = gate.expires_at - ready.events[4].at - 8000;
        let db = state.join("forgecrade.sqlite");
        let original = root.join("original.sqlite");
        fs::rename(&db, &original)?;
        drop(forgecrade_persistence::Store::open(&db)?);
        {
            let conn = Connection::open(&db)?;
            conn.execute(
                "ATTACH DATABASE ?1 AS original",
                [original.to_str().ok_or("path")?],
            )?;
            let count=conn.execute("INSERT INTO main.task_events(sequence,body,key,hash)
                SELECT sequence,CASE WHEN json_extract(body,'$.status')='awaiting_approval'
                THEN json_set(body,'$.at',json_extract(body,'$.at')-?1,'$.gate.expiresAt',json_extract(body,'$.gate.expiresAt')-?1)
                ELSE json_set(body,'$.at',json_extract(body,'$.at')-?1) END,key,hash
                FROM original.task_events ORDER BY sequence",[i64::try_from(shift)?])?;
            assert_eq!(count, 5);
        }
        let mut desktop = Desktop::launch(&display, root, Some("atlas"))?;
        let window = mapped(&display, &mut desktop)?;
        display.click(window, 403, 34)?;
        display.click(window, 230, 99)?;
        observed(&mut desktop, root, "review")?;
        if outside {
            for _ in 0..3 {
                display.focus_and_key(window, "shift+Tab")?;
            }
            observed(&mut desktop, root, "outside")?;
        } else {
            observed(&mut desktop, root, "expired")?;
            display.focus_and_key(window, "Tab")?;
            observed(&mut desktop, root, "advanced")?;
        }
        desktop.stop()?;
        let client = runtime.block_on(Client::open_at(state))?;
        assert_eq!(runtime.block_on(client.task_snapshot())?.events.len(), 5);
    }
    Ok(())
}

#[test]
#[ignore = "requires private Xvfb and native_probe"]
fn native_invoice_reservation_cancel() -> TestResult<()> {
    use forgecrade_application::invoice::{Invoice, Scenario, Status};
    let arena = tempfile::tempdir()?;
    let root = arena.path();
    let display = IsolatedDisplay::start(root)?;
    let state = root.join("data/forgecrade/state");
    let runtime = tokio::runtime::Runtime::new()?;
    drop(runtime.block_on(Client::open_at(state.clone()))?);
    let fixture = Invoice::open(&state.join("forgecrade.sqlite"), &state.join("invoice"))?;
    let (send, recv) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let worker = thread::spawn(move || {
        fixture.run_observed(Scenario::Standard, None, |plan| {
            if send.send(plan.turns).is_ok() {
                let _ = wait.recv_timeout(WAIT);
            }
        })
    });
    let turns = recv.recv_timeout(WAIT)?;
    let mut desktop = Desktop::launch(&display, root, Some("invoice"))?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 403, 34)?;
    observed(&mut desktop, root, "reserved")?;
    display.focus_and_key(window, "Return")?;
    observed(&mut desktop, root, "cancelling")?;
    release.send(())?;
    let done = worker.join().map_err(|_| "dispatcher")??;
    assert_eq!(done.status, Status::Cancelled);
    assert_eq!(done.turns, turns);
    assert!(done.reviews.is_empty() && done.integrated_sha.is_none());
    observed(&mut desktop, root, "revoked")?;
    desktop.stop()?;
    let client = runtime.block_on(Client::open_at(state))?;
    assert_eq!(runtime.block_on(client.invoice_snapshot())?, Some(done));
    Ok(())
}

#[test]
#[ignore = "requires private Xvfb and native_probe"]
fn native_invoice_inbox_keyboard() -> TestResult<()> {
    use forgecrade_application::invoice::{Control, ControlAction, Invoice, Scenario, Status};
    use forgecrade_persistence::{AuditActor, FixtureChoice, Store, TaskCommand};
    let runtime = tokio::runtime::Runtime::new()?;
    for atlas in [false, true] {
        for outside in [false, true] {
            let arena = tempfile::tempdir()?;
            let root = arena.path();
            let display = IsolatedDisplay::start(root)?;
            let state = root.join("data/forgecrade/state");
            let client = runtime.block_on(Client::open_at(state.clone()))?;
            let db = state.join("forgecrade.sqlite");
            let fixture = Invoice::open(&db, &state.join("invoice"))?;
            let gate = if atlas {
                let registered = runtime.block_on(client.task_register())?;
                let TaskTransition::Registered { base_sha, .. } = registered.events[0].transition
                else {
                    return Err("registration".into());
                };
                let ready = runtime.block_on(client.task_start(base_sha))?;
                let TaskTransition::AwaitingApproval { gate, .. } = &ready.events[4].transition
                else {
                    return Err("gate".into());
                };
                Some(gate.clone())
            } else {
                assert_eq!(
                    fixture.run(Scenario::Standard, None)?.status,
                    Status::AwaitingApproval
                );
                None
            };
            drop(client);
            let mut desktop = Desktop::launch(&display, root, Some("inbox"))?;
            let window = mapped(&display, &mut desktop)?;
            display.click(window, 403, 34)?;
            observed(&mut desktop, root, "row")?;
            if outside {
                for _ in 0..2 {
                    display.focus_and_key(window, "shift+Tab")?;
                }
            }
            if let Some(gate) = gate {
                let at = u64::try_from(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)?
                        .as_millis(),
                )?;
                Store::open(&db)?.task_command(
                    &TaskCommand::Decide {
                        key: "native-reject",
                        gate: &gate,
                        choice: FixtureChoice::Reject,
                    },
                    at,
                    |_| {
                        Ok(TaskTransition::Rejected {
                            approval_id: gate.id,
                            actor: AuditActor::LocalReviewer,
                        })
                    },
                )?;
            } else {
                let plan = fixture.snapshot()?.ok_or("invoice")?;
                fixture.control(Control::new(plan.seed.run, ControlAction::Cancel))?;
            }
            if outside {
                observed(&mut desktop, root, "outside")?;
            } else {
                observed(&mut desktop, root, "returned")?;
                display.focus_and_key(window, "Tab")?;
                observed(&mut desktop, root, "advanced")?;
            }
            desktop.stop()?;
            let client = runtime.block_on(Client::open_at(state))?;
            if atlas {
                assert!(matches!(
                    runtime
                        .block_on(client.task_snapshot())?
                        .events
                        .last()
                        .map(|e| &e.transition),
                    Some(TaskTransition::Rejected { .. })
                ));
            } else {
                assert_eq!(
                    runtime
                        .block_on(client.invoice_snapshot())?
                        .ok_or("plan")?
                        .status,
                    Status::Cancelled
                );
            }
        }
    }
    Ok(())
}

fn submit_offline(
    display: &IsolatedDisplay,
    root: &Path,
    bundle: &Path,
    expected: &str,
) -> TestResult<()> {
    let mut chooser = Desktop::launch(display, root, Some("consent"))?;
    let window = mapped(display, &mut chooser)?;
    display.click(window, 99, 180)?;
    observed(&mut chooser, root, "consent")?;
    display.focus_and_key(window, "space")?;
    observed(&mut chooser, root, "choose")?;
    display.focus_and_key(window, "Return")?;
    let dialog = wait_for("T3 selection", || {
        display.visible_window(chooser.child.id(), "^Autorizza un turno offline")
    })?;
    select_directory(
        display,
        dialog,
        chooser.child.id(),
        "^Autorizza un turno offline",
        bundle,
    )?;
    let until = Instant::now() + Duration::from_secs(180);
    while !root.join(expected).exists() {
        chooser.running()?;
        if Instant::now() >= until {
            return Err("peer observation timeout".into());
        }
        thread::sleep(Duration::from_millis(100));
    }
    chooser.stop()?;
    fs::remove_file(root.join(expected))?;
    Ok(())
}

#[test]
#[ignore = "requires pinned T3 and local limit peers, private Xvfb and sandbox"]
fn pinned_t3_peer_limits_survive_window_restart() -> TestResult<()> {
    use forgecrade_application::{Command as Action, PlanningIssue};
    let bundle = PathBuf::from(env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?);
    let runtime = tokio::runtime::Runtime::new()?;
    let examples = Path::new(env!("CARGO_BIN_EXE_forgecrade")).with_file_name("examples");
    for (stage, issue) in [
        ("quota", PlanningIssue::Quota),
        ("limited", PlanningIssue::RateLimit),
    ] {
        let arena = tempfile::tempdir()?;
        let root = arena.path();
        let state = root.join("data/forgecrade/state");
        let project = runtime.block_on(prepare_text_request(root, true, true))?;
        let display = IsolatedDisplay::start(root)?;
        let binaries = tempfile::tempdir_in(&examples)?;
        let probe = binaries.path().join("native_probe");
        fs::hard_link(examples.join("native_probe"), &probe)?;
        fs::hard_link(
            examples.join(format!("peer_{stage}")),
            binaries.path().join("forgecrade-t3-sidecar"),
        )?;
        std::os::unix::fs::symlink(probe, root.join("native_probe"))?;
        submit_offline(&display, root, &bundle, stage)?;
        let mut desktop = Desktop::launch(&display, root, Some("planning"))?;
        let window = mapped(&display, &mut desktop)?;
        display.click(window, 99, 180)?;
        observed(&mut desktop, root, stage)?;
        desktop.stop()?;
        let client = runtime.block_on(Client::open_at(state.clone()))?;
        let view = runtime
            .block_on(client.execute(Action::Select(project.id)))?
            .selected
            .ok_or("selection")?;
        assert_eq!(view.version, project.version + 2);
        let plan = view.runs[0].planning.as_ref().ok_or("attempt")?;
        assert_eq!(plan.issue, Some(issue));
        assert!(view.runs[0].workflow.is_none());
        let claims = fs::read_dir(&state)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|file| file.file_name().to_string_lossy().starts_with("t3-claim-"))
            .count();
        assert_eq!(claims, 1);
        assert!(state.join(format!("t3-claim-{}.json", plan.id)).is_file());
    }
    Ok(())
}

#[test]
#[ignore = "requires verified T3 0.1.16, adjacent sidecar, native_probe and Linux sandbox"]
fn pinned_t3_proposal_reopens_and_launches_once() -> TestResult<()> {
    pinned_proposal(false)
}

#[test]
#[ignore = "requires verified T3 0.1.16, adjacent sidecar, native_probe and Linux sandbox"]
fn pinned_text_author_examples_and_reviewer() -> TestResult<()> {
    pinned_proposal(true)
}

fn pinned_proposal(offline: bool) -> TestResult<()> {
    use forgecrade_application::{Command as Action, WorkMode, WorkflowStatus, work_ref};
    let bundle = PathBuf::from(env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?);
    let arena = tempfile::tempdir()?;
    let root = arena.path();
    let state = root.join("data/forgecrade/state");
    let runtime = tokio::runtime::Runtime::new()?;
    let project = runtime.block_on(prepare_text_request(root, true, true))?;
    let run = project.runs[0].id;
    let display = IsolatedDisplay::start(root)?;
    submit_offline(&display, root, &bundle, "proposed")?;
    let client = runtime.block_on(Client::open_at(state.clone()))?;
    let proposed = runtime
        .block_on(client.execute(Action::Select(project.id)))?
        .selected
        .ok_or("selection")?;
    let planning = proposed.runs[0].planning.as_ref().ok_or("proposal")?;
    assert_eq!(planning.mode, WorkMode::T3);
    assert!(planning.turn.as_ref().is_some_and(|t| t.valid()));
    assert!(proposed.runs[0].workflow.is_none());
    drop(client);
    let mut desktop = Desktop::launch(&display, root, Some("planning"))?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 99, 180)?;
    observed(&mut desktop, root, "proposed")?;
    assert_eq!(
        latest_text(&mut desktop, Instant::now() + WAIT)?,
        "suggested"
    );
    if offline {
        display.focus_and_key(window, "shift+Tab")?;
        display.focus_and_key(window, "Return")?;
        let dialog = wait_for("Text role consent", || {
            display.visible_window(
                desktop.child.id(),
                "^Conferma digest e autorizza Testo T3 offline",
            )
        })?;
        display.focus_and_key(dialog, "alt+y")?;
        let title = "^Seleziona T3 Code 0.1.16 per Testo";
        let chooser = wait_for("Text runtime", || {
            display.visible_window(desktop.child.id(), title)
        })?;
        select_directory(&display, chooser, desktop.child.id(), title, &bundle)?;
        let until = Instant::now() + Duration::from_secs(180);
        while !root.join("review").exists() {
            desktop.running()?;
            if Instant::now() >= until {
                return Err("Text roles did not reach review".into());
            }
            thread::sleep(Duration::from_millis(100));
        }
    } else {
        display.focus_and_key(window, "Return")?;
        observed(&mut desktop, root, "review")?;
    }
    assert_eq!(latest_text(&mut desktop, Instant::now() + WAIT)?, "gate");
    display.focus_and_key(window, "Return")?;
    let dialog = wait_for("delivery", || {
        display.visible_window(desktop.child.id(), "^Integra nella ref locale$")
    })?;
    display.focus_and_key(dialog, "alt+y")?;
    wait_until("delivery receipt", Instant::now() + WAIT, |end| {
        Ok((latest_text(&mut desktop, end)? == "delivered").then_some(()))
    })?;
    desktop.stop()?;
    let client = runtime.block_on(Client::open_at(state.clone()))?;
    let done = runtime
        .block_on(client.execute(Action::Select(project.id)))?
        .selected
        .ok_or("reopened")?;
    assert_eq!(done.runs[0].planning, proposed.runs[0].planning);
    let flow = done.runs[0].workflow.as_ref().ok_or("workflow")?;
    assert_eq!(flow.status(), WorkflowStatus::Delivered);
    if offline {
        assert_eq!(flow.mode, WorkMode::Offline);
        let bindings: Vec<_> = flow
            .attempts
            .iter()
            .filter_map(|a| a.outcome.as_ref()?.turn.as_ref())
            .collect();
        assert_eq!(bindings.len(), 3);
        assert_eq!(
            bindings[2].input_sha,
            flow.gate().ok_or("delivered gate")?.candidate
        );
        assert_ne!(bindings[0].thread_id, bindings[1].thread_id);
    } else {
        assert_eq!(flow.mode, WorkMode::Local);
    }
    assert!(root.join("Testo/.git").join(work_ref(run)).is_file());
    let db = Connection::open_with_flags(
        state.join("forgecrade.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    for action in ["suggest", "suggested"] {
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM project_events WHERE json_extract(body,'$.action')=?1",
                [action],
                |row| row.get::<_, i64>(0)
            )?,
            1
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires private Xvfb and native_probe"]
fn native_invoice_historical_runtime_is_observational() -> TestResult<()> {
    use forgecrade_application::invoice::{self, PlanEvent};
    use forgecrade_persistence::Store;
    let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../crates/invoice/tests/fixtures/legacy-plans.json"
    ))?;
    let capture = cases
        .into_iter()
        .find(|c| c["name"] == "t3-reviewed")
        .ok_or("T3 capture")?;
    let events: Vec<PlanEvent> = serde_json::from_value(capture["events"].clone())?;
    let arena = tempfile::tempdir()?;
    let root = arena.path();
    let display = IsolatedDisplay::start(root)?;
    let state = root.join("data/forgecrade/state");
    let runtime = tokio::runtime::Runtime::new()?;
    drop(runtime.block_on(Client::open_at(state.clone()))?);
    let db = state.join("forgecrade.sqlite");
    Store::open(&db)?.update_invoice(|_| Ok(events.clone()), invoice::validate_history)?;
    let mut desktop = Desktop::launch(&display, root, Some("invoice"))?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 403, 34)?;
    observed(&mut desktop, root, "historical")?;
    desktop.stop()?;
    assert_eq!(Store::open(&db)?.invoice_events::<PlanEvent>()?, events);
    assert!(!state.join("invoice/repo").exists());
    Ok(())
}

fn select_directory(
    display: &IsolatedDisplay,
    dialog: u32,
    pid: u32,
    title: &str,
    bundle: &Path,
) -> TestResult<()> {
    thread::sleep(Duration::from_millis(400));
    display.focus_and_key(dialog, "alt+Home")?;
    thread::sleep(Duration::from_millis(400));
    display.focus_and_key(dialog, "ctrl+l")?;
    display.focus_and_key(dialog, "ctrl+a")?;
    thread::sleep(Duration::from_millis(200));
    let path = format!("{}/", bundle.to_str().ok_or("bundle encoding")?);
    assert!(
        display
            .xdotool(&["type", "--clearmodifiers", "--delay", "5", "--", &path])?
            .status
            .success()
    );
    thread::sleep(Duration::from_millis(700));
    display.focus_and_key(dialog, "Return")?;
    thread::sleep(Duration::from_millis(650));
    if display.visible_window(pid, title)?.is_some() {
        display.focus_and_key(dialog, "alt+o")?;
    }
    wait_for("chooser closed", || {
        Ok(display.visible_window(pid, title)?.is_none().then_some(()))
    })?;
    Ok(())
}

#[test]
#[ignore = "requires pinned T3 0.1.16, Linux sandbox, private Xvfb and native_probe"]
fn pinned_invoice_reopens_networkless_candidate() -> TestResult<()> {
    use forgecrade_application::invoice::{Invoice, Status};
    let arena = tempfile::tempdir()?;
    let root = arena.path();
    let bundle = PathBuf::from(env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?);
    let display = IsolatedDisplay::start(root)?;
    let state = root.join("data/forgecrade/state");
    let fixture = Invoice::open(&state.join("forgecrade.sqlite"), &state.join("invoice"))?;
    let mut desktop = Desktop::launch(&display, root, Some("invoice"))?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 403, 34)?;
    observed(&mut desktop, root, "authorize-invoice")?;
    display.focus_and_key(window, "Return")?;
    let consent = wait_for("invoice consent", || {
        display.visible_window(desktop.child.id(), "^Autorizza Invoice T3 offline")
    })?;
    display.focus_and_key(consent, "alt+y")?;
    let title = "^Seleziona T3 Code 0.1.16 per Invoice";
    let dialog = wait_for("bundle", || {
        display.visible_window(desktop.child.id(), title)
    })?;
    select_directory(&display, dialog, desktop.child.id(), title, &bundle)?;
    let until = Instant::now() + Duration::from_secs(180);
    while !root.join("invoice-ready").exists() {
        desktop.running()?;
        if Instant::now() >= until {
            let phase = fixture.snapshot()?.map(|p| {
                (
                    p.status,
                    p.paused,
                    p.turns,
                    p.hold,
                    p.limit,
                    p.reviews.len(),
                )
            });
            return Err(format!(
                "invoice gate timeout (status, paused, turns, hold, limit, reviews) {phase:?}"
            )
            .into());
        }
        thread::sleep(Duration::from_millis(100));
    }
    let gate = fixture.snapshot()?.ok_or("gate")?;
    assert_eq!(gate.status, Status::AwaitingApproval);
    assert_eq!(gate.turns, 4);
    let audit = fixture.audit()?;
    desktop.stop()?;
    fs::remove_file(root.join("invoice-ready"))?;
    let mut desktop = Desktop::launch(&display, root, Some("invoice"))?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 403, 34)?;
    observed(&mut desktop, root, "invoice-ready")?;
    assert_eq!(fixture.audit()?, audit);
    display.focus_and_key(window, "Return")?;
    observed(&mut desktop, root, "invoice-confirm")?;
    display.focus_and_key(window, "Return")?;
    let approve = wait_for("invoice approval", || {
        display.visible_window(desktop.child.id(), "^Integra la fattura")
    })?;
    display.focus_and_key(approve, "alt+y")?;
    let until = Instant::now() + Duration::from_secs(180);
    loop {
        desktop.running()?;
        let current = fixture.snapshot()?.ok_or("missing")?;
        if current.status == Status::Integrated {
            assert_eq!(current.turns, 4);
            assert_eq!(current.reviews, gate.reviews);
            assert_eq!(current.integrated_sha, gate.candidate.map(|c| c.sha));
            break;
        }
        if Instant::now() >= until {
            return Err("integration timeout".into());
        }
        thread::sleep(Duration::from_millis(200));
    }
    desktop.stop()?;
    Ok(())
}

#[test]
#[ignore = "requires private Xvfb and native_probe"]
fn native_invoice_resume_retains_cancel_control() -> TestResult<()> {
    use forgecrade_application::invoice::{Control, ControlAction, Invoice, Scenario, Status};
    let arena = tempfile::tempdir()?;
    let root = arena.path();
    let display = IsolatedDisplay::start(root)?;
    let state = root.join("data/forgecrade/state");
    let runtime = tokio::runtime::Runtime::new()?;
    drop(runtime.block_on(Client::open_at(state.clone()))?);
    let engine = Invoice::open(&state.join("forgecrade.sqlite"), &state.join("invoice"))?;
    let paused = engine.run_observed(Scenario::Standard, None, |plan| {
        engine
            .control(Control::new(plan.seed.run, ControlAction::Pause))
            .unwrap();
    })?;
    assert!(paused.paused);
    let mut desktop = Desktop::launch(&display, root, Some("resume"))?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 403, 34)?;
    observed(&mut desktop, root, "resume-invoice")?;
    display.focus_and_key(window, "Return")?;
    observed(&mut desktop, root, "reserved")?;
    let live = engine.snapshot()?.ok_or("resume")?;
    assert_eq!(live.seed.run, paused.seed.run);
    assert_eq!(live.status, Status::Reserved);
    assert_eq!(live.pending, paused.next_wave()?);
    assert_eq!(live.turns, paused.turns + 2);
    display.focus_and_key(window, "Return")?;
    wait_for("revoke resumed work", || {
        Ok(engine
            .snapshot()?
            .filter(|p| p.status == Status::Cancelling))
    })?;
    fs::write(root.join("resume-release"), [])?;
    let done = wait_for("cancel resumed work", || {
        desktop.running()?;
        Ok(engine.snapshot()?.filter(|p| p.status == Status::Cancelled))
    })?;
    assert_eq!(done.turns, live.turns);
    assert!(done.integrated_sha.is_none() && done.lease.is_none());
    desktop.stop()?;
    let client = runtime.block_on(Client::open_at(state))?;
    assert_eq!(runtime.block_on(client.invoice_snapshot())?, Some(done));
    Ok(())
}

#[test]
#[ignore = "requires verified T3 0.1.16, adjacent sidecar, native_probe and Linux sandbox"]
fn pinned_minutes_roles_reopen_before_decision() -> TestResult<()> {
    use forgecrade_application::{MinutesStatus, minutes_profile::Minutes};
    let arena = tempfile::tempdir()?;
    let root = arena.path();
    let bundle = PathBuf::from(env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?);
    let display = IsolatedDisplay::start(root)?;
    let mut desktop = Desktop::launch(&display, root, Some("minutes"))?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 403, 34)?;
    display.click(window, 476, 99)?;
    display.click(window, 147, 452)?;
    observed(&mut desktop, root, "authorize-minutes")?;
    let state = desktop.state.join("minutes");
    let fixture = Minutes::open(&state)?;
    display.focus_and_key(window, "Return")?;
    let consent = wait_for("Minutes consent", || {
        display.visible_window(desktop.child.id(), "^Autorizza Minutes T3 offline")
    })?;
    assert_eq!(fixture.view().status, MinutesStatus::Registered);
    display.focus_and_key(consent, "alt+y")?;
    let title = "^Seleziona T3 Code 0.1.16 per Minutes";
    let chooser = wait_for("Minutes runtime", || {
        display.visible_window(desktop.child.id(), title)
    })?;
    select_directory(&display, chooser, desktop.child.id(), title, &bundle)?;
    let until = Instant::now() + Duration::from_secs(180);
    let gate = loop {
        desktop.running()?;
        let view = fixture.view();
        if let Some(gate) = view.gate {
            break gate;
        }
        if Instant::now() >= until
            || !matches!(
                view.status,
                MinutesStatus::Registered | MinutesStatus::Running | MinutesStatus::Paused
            )
        {
            return Err(format!("Minutes state {:?}", view.status).into());
        }
        thread::sleep(Duration::from_millis(200));
    };
    desktop.stop()?;
    let ledger = state.join("rust-journal-v1.json");
    let durable = fs::read_to_string(&ledger)?;
    assert!(durable.contains("\"roles\""));
    let mut desktop = Desktop::launch(&display, root, Some("minutes"))?;
    let window = mapped(&display, &mut desktop)?;
    display.click(window, 403, 34)?;
    display.click(window, 476, 99)?;
    thread::sleep(Duration::from_secs(1));
    display.click(window, 152, 571)?;
    display.focus_and_key(window, "Tab")?;
    display.focus_and_key(window, "Return")?;
    let modal = wait_for("Minutes decision", || {
        display.visible_window(desktop.child.id(), "^Approva consegna locale$")
    })?;
    assert_eq!(fs::read_to_string(&ledger)?, durable);
    display.focus_and_key(modal, "alt+y")?;
    wait_for("Minutes delivery", || {
        Ok((fixture.view().status == MinutesStatus::Delivered).then_some(()))
    })?;
    assert_eq!(
        git_at(
            &state.join("repo"),
            &["rev-parse", "refs/forgecrade/private/minutes"]
        )?,
        gate.candidate.as_str()
    );
    desktop.stop()?;
    Ok(())
}

#[test]
#[ignore = "requires private Xvfb and native_probe"]
fn native_invoice_atlas_activation_and_decision_focus() -> TestResult<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    for approve in [true, false] {
        let arena = tempfile::tempdir()?;
        let root = arena.path();
        let display = IsolatedDisplay::start(root)?;
        let state = root.join("data/forgecrade/state");
        let client = runtime.block_on(Client::open_at(state.clone()))?;
        let registered = runtime.block_on(client.task_register())?;
        let TaskTransition::Registered { base_sha, .. } = registered.events[0].transition else {
            return Err("registration".into());
        };
        runtime.block_on(client.task_start(base_sha))?;
        drop(client);
        let mut desktop = Desktop::launch(&display, root, Some("inbox"))?;
        let window = mapped(&display, &mut desktop)?;
        display.click(window, 403, 34)?;
        observed(&mut desktop, root, "row")?;
        display.focus_and_key(window, "Return")?;
        observed(&mut desktop, root, "atlas-title")?;
        observed(&mut desktop, root, "atlas-ready")?;
        display.focus_and_key(window, "Tab")?;
        observed(&mut desktop, root, "atlas-next")?;
        // WebKit can include the scrollable diff in addition to the two copy buttons.
        for _ in 0..5 {
            display.focus_and_key(window, "Tab")?;
            std::thread::sleep(std::time::Duration::from_millis(220));
            if root.join("atlas-approve").exists() {
                break;
            }
        }
        observed(&mut desktop, root, "atlas-approve")?;
        if !approve {
            display.focus_and_key(window, "Tab")?;
            observed(&mut desktop, root, "atlas-reject")?;
        }
        display.focus_and_key(window, "Return")?;
        let title = if approve {
            "^Approva risultato$"
        } else {
            "^Rifiuta risultato$"
        };
        let modal = wait_for("Atlas decision", || {
            display.visible_window(desktop.child.id(), title)
        })?;
        display.focus_and_key(modal, "alt+y")?;
        observed(&mut desktop, root, "atlas-outcome")?;
        desktop.stop()?;
        let client = runtime.block_on(Client::open_at(state))?;
        let task = runtime.block_on(client.task_snapshot())?;
        assert_eq!(task.events.len(), 6);
        assert!(matches!(
            (approve, &task.events[5].transition),
            (true, TaskTransition::Approved { .. }) | (false, TaskTransition::Rejected { .. })
        ));
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "requires pinned offline stock Codex, Linux sandbox, private Xvfb and native_probe"]
fn stock_codex_requires_fresh_desktop_consent_and_grants_no_turns() -> TestResult<()> {
    use forgecrade_persistence::Store;
    let arena = tempfile::tempdir()?;
    let root = arena.path();
    let bin = PathBuf::from(env::var_os("FORGECRADE_TEST_STOCK_CODEX").ok_or("stock bin")?);
    let display = IsolatedDisplay::start(root)?;
    for accept in [false, true] {
        let mut desktop = Desktop::launch(&display, root, Some("stock"))?;
        let window = mapped(&display, &mut desktop)?;
        display.click(window, 403, 34)?;
        for stage in ["stock-tab", "stock-choose"] {
            observed(&mut desktop, root, stage)?;
            fs::remove_file(root.join(stage))?;
            display.focus_and_key(window, "Return")?;
        }
        let title = "^Seleziona la cartella bin di Codex";
        let chooser = wait_for("stock chooser", || {
            display.visible_window(desktop.child.id(), title)
        })?;
        select_directory(&display, chooser, desktop.child.id(), title, &bin)?;
        observed(&mut desktop, root, "stock-preparing")?;
        fs::remove_file(root.join("stock-preparing"))?;
        // Hashing both input and staged copies is governed by the production
        // staging deadline, independently of the 12s interaction watchdog.
        let until = Instant::now() + Duration::from_secs(30);
        while !root.join("stock-consent").is_file() {
            desktop.running()?;
            if root.join("stock-error").exists() || Instant::now() >= until {
                return Err("stock verification failed before consent".into());
            }
            thread::sleep(Duration::from_millis(25));
        }
        fs::remove_file(root.join("stock-consent"))?;
        assert!(!root.join("stock-ready").exists());
        if !accept {
            display.focus_and_key(window, "Tab")?;
        }
        display.focus_and_key(window, "Return")?;
        if accept {
            observed(&mut desktop, root, "stock-ready")?;
        } else {
            observed(&mut desktop, root, "stock-discarded")?;
            assert!(!root.join("stock-ready").exists());
        }
        desktop.stop()?;
        assert!(
            Store::open(&desktop.state.join("forgecrade.sqlite"))?
                .projects()?
                .is_empty()
        );
        assert!(!desktop.state.join("workflows").exists());
    }
    Ok(())
}
