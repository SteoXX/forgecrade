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

    // These clicks address the native window at its fixed 1280 × 820 logical size.
    // The title and process predicates above and the geometry check fence the coordinates.
    wait_for_stage_after(&mut desktop, &journal, "registered", || {
        // X11 can map the window before WebKit has attached the click handlers.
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
        stage(&journal)?.as_deref(),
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
        let output = self.xdotool(&[
            "search",
            "--all",
            "--onlyvisible",
            "--pid",
            &pid.to_string(),
            "--name",
            title,
        ])?;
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
        let child = display
            .on_display(env!("CARGO_BIN_EXE_forgecrade"))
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
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = observation()? {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(
                io::Error::new(io::ErrorKind::TimedOut, format!("waiting for {label}")).into(),
            );
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn stage(database: &Path) -> TestResult<Option<String>> {
    let sqlite = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    sqlite.busy_timeout(Duration::from_millis(200))?;
    Ok(sqlite
        .query_row(
            "SELECT json_extract(body, '$.status') FROM task_events ORDER BY sequence DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

fn wait_for_stage(desktop: &mut Desktop, journal: &Path, expected: &str) -> TestResult<()> {
    wait_for(expected, || {
        desktop.running()?;
        Ok((stage(journal)?.as_deref() == Some(expected)).then_some(()))
    })
}

fn wait_for_stage_after(
    desktop: &mut Desktop,
    journal: &Path,
    expected: &str,
    mut action: impl FnMut() -> TestResult<()>,
) -> TestResult<()> {
    let mut next_retry = Instant::now();
    wait_for(expected, || {
        desktop.running()?;
        if stage(journal)?.as_deref() == Some(expected) {
            return Ok(Some(()));
        }
        if Instant::now() >= next_retry {
            action()?;
            next_retry = Instant::now() + Duration::from_secs(1);
        }
        Ok(None)
    })
}
