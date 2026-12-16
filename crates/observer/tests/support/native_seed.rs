//! Test-only bootstrap for a single synthetic author turn in the real T3 history.

use std::{
    env, fs,
    io::{self, BufRead, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const T3: &str = "/opt/t3/t3";
const THREAD: &str = "1bf676b4-01de-4e31-bb72-2c2c2c2c2c20";
const TURN: &str = "1bf676b4-01de-4e31-bb72-2c2c2c2c2c21";
const ITEM: &str = "1bf676b4-01de-4e31-bb72-2c2c2c2c2c22";

fn unsupported() -> io::Error {
    io::Error::other("unexpected synthetic T3 qualification input")
}

fn string_field<'a>(line: &'a str, field: &str) -> Option<&'a str> {
    let tail = line
        .split_once(&format!("\"{field}\""))?
        .1
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    Some(tail.strip_prefix('"')?.split_once('"')?.0)
}

fn id_field(line: &str) -> Option<&str> {
    let tail = line
        .split_once("\"id\"")?
        .1
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    if let Some(quoted) = tail.strip_prefix('"') {
        let (id, _) = quoted.split_once('"')?;
        return id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-:%".contains(&byte))
            .then(|| &tail[..id.len() + 2]);
    }
    let id = tail.split([',', '}', ' ']).next()?;
    (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then_some(id)
}

fn respond(id: &str, body: &str) -> io::Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{{\"id\":{id},\"result\":{body}}}")?;
    output.flush()
}

fn run_turn(status: &str, started: u128, finished: &str) -> String {
    format!(
        r#"{{"id":"{TURN}","items":[],"itemsView":"notLoaded","status":"{status}","error":null,"startedAt":{started},"completedAt":{finished},"durationMs":null}}"#
    )
}

fn synthetic_peer() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--version" | "-V"))
    {
        println!("codex-cli 0.177.1");
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--help") {
        println!("app-server --stdio");
        return Ok(());
    }
    let area = PathBuf::from(env::var_os("FORGE_TEST_AREA").ok_or_else(unsupported)?);
    let allowed = area.join("t3-runtime/worktrees/repo");
    let mut workspace = None;
    for line in io::stdin().lock().lines() {
        let line = line?;
        let Some(method) = string_field(&line, "method") else {
            return Err(unsupported());
        };
        let Some(id) = id_field(&line) else {
            continue;
        };
        match method {
            "initialize" => respond(
                id,
                r#"{"userAgent":"forgecrade-fixture/1","codexHome":"/tmp","platformFamily":"unix","platformOs":"linux"}"#,
            )?,
            "account/read" => respond(id, r#"{"account":null,"requiresOpenaiAuth":false}"#)?,
            "model/list" | "skills/list" => respond(id, r#"{"data":[]}"#)?,
            "thread/start" => {
                let cwd = string_field(&line, "cwd").ok_or_else(unsupported)?;
                let path = PathBuf::from(cwd);
                if path.parent() != Some(&allowed)
                    || path.canonicalize()? != path
                    || !cwd
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte))
                {
                    return Err(unsupported());
                }
                workspace = Some(path);
                respond(
                    id,
                    &format!(
                        r#"{{"thread":{{"id":"{THREAD}","sessionId":"{THREAD}","extra":null,"forkedFromId":null,"parentThreadId":null,"preview":"","projectId":null,"ephemeral":false,"historyMode":"legacy","modelProvider":"fixture","createdAt":0,"updatedAt":0,"recencyAt":0,"status":{{"type":"idle"}},"path":null,"cwd":"{cwd}","cliVersion":"0.177.1","source":"vscode","canAcceptDirectInput":true,"threadSource":null,"agentNickname":null,"agentRole":null,"gitInfo":null,"name":null,"turns":[]}},"model":"gpt-6-luna","modelProvider":"fixture","serviceTier":null,"cwd":"{cwd}","runtimeWorkspaceRoots":["{cwd}"],"instructionSources":[],"approvalPolicy":"never","approvalsReviewer":"user","sandbox":{{"type":"readOnly","networkAccess":false}},"activePermissionProfile":null,"reasoningEffort":null,"multiAgentMode":"explicitRequestOnly"}}"#
                    ),
                )?;
            }
            "turn/start" => {
                let path = workspace.take().ok_or_else(unsupported)?;
                let worktree = path
                    .file_name()
                    .and_then(|part| part.to_str())
                    .ok_or_else(unsupported)?;
                let started = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_millis();
                let completed = started + 1;
                fs::write(
                    path.join("index.mjs"),
                    b"export function format(value) { return value.trim() }\n",
                )?;
                fs::write(
                    area.join("worktree-path"),
                    path.as_os_str().as_encoded_bytes(),
                )?;
                fs::write(
                    area.join("intervals").join(format!("{worktree}.started")),
                    started.to_string(),
                )?;
                fs::write(
                    area.join("intervals").join(format!("{worktree}.json")),
                    format!(r#"{{"startedAt":{started},"completedAt":{completed}}}"#),
                )?;
                let running = run_turn("inProgress", started, "null");
                respond(id, &format!(r#"{{"turn":{running}}}"#))?;
                let mut output = io::stdout().lock();
                writeln!(
                    output,
                    r#"{{"method":"turn/started","params":{{"threadId":"{THREAD}","turn":{running}}}}}"#
                )?;
                writeln!(
                    output,
                    r#"{{"method":"item/completed","params":{{"threadId":"{THREAD}","turnId":"{TURN}","item":{{"type":"agentMessage","id":"{ITEM}","text":"DONE","phase":"final_answer","moderation":null,"memoryCitation":null,"delivery":null,"questions":null,"startedAtMs":{started},"completedAtMs":{completed}}},"completedAtMs":{completed}}}}}"#
                )?;
                let done = run_turn("completed", started, &completed.to_string());
                writeln!(
                    output,
                    r#"{{"method":"turn/completed","params":{{"threadId":"{THREAD}","turn":{done}}}}}"#
                )?;
                output.flush()?;
            }
            "thread/name/set" | "thread/sample" => respond(id, "{}")?,
            _ => {
                let mut output = io::stdout().lock();
                writeln!(
                    output,
                    "{{\"id\":{id},\"error\":{{\"code\":-32000,\"message\":\"Fixture command refused\"}}}}"
                )?;
                output.flush()?;
            }
        }
    }
    Ok(())
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn bootstrap() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [base, branch, title] = args.as_slice() else {
        return Err(unsupported());
    };
    let area = PathBuf::from(env::var_os("FORGE_TEST_AREA").ok_or_else(unsupported)?);
    if fs::read_to_string("/proc/net/dev")?
        .lines()
        .skip(2)
        .any(|line| !line.trim_start().starts_with("lo:"))
        || Path::new("/broker").exists()
        || Path::new("/home").exists()
        || env::var("HOME").ok().as_deref() != Some("/tmp")
    {
        return Err(unsupported());
    }
    let version = Command::new(T3).arg("--version").output()?;
    if !version.status.success() || version.stdout != b"t3 v0.1.16\n" {
        return Err(unsupported());
    }
    let runtime = area.join("t3-runtime");
    let project = env::current_dir()?;
    let mut server = Server(
        Command::new(T3)
            .args([
                "--mode=desktop",
                "--host=127.0.0.1",
                "--port=38241",
                "--no-browser",
                "--base-dir",
            ])
            .arg(&runtime)
            .arg("--auto-bootstrap-project-from-cwd")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let status_ok = |status: ExitStatus| {
        if status.success() {
            Ok(())
        } else {
            Err(unsupported())
        }
    };
    let list = || {
        Command::new(T3)
            .args(["thread", "list", "--project"])
            .arg(&project)
            .args(["--json", "--base-dir"])
            .arg(&runtime)
            .stdin(Stdio::null())
            .output()
    };
    let mut ready = false;
    for _ in 0..100 {
        if server.0.try_wait()?.is_some() {
            return Err(io::Error::other("synthetic T3 server stopped"));
        }
        if TcpStream::connect(("127.0.0.1", 38241)).is_ok() && list()?.status.success() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !ready {
        return Err(io::Error::other("synthetic T3 server not ready"));
    }
    status_ok(
        Command::new(T3)
            .args([
                "thread",
                "start",
                "--title",
                title,
                "--provider",
                "codex",
                "--model",
                "gpt-6-luna",
                "--worktree",
                base,
                "--branch",
                branch,
                "--base-dir",
            ])
            .arg(&runtime)
            .args(["--json", "--"])
            .arg(&project)
            .arg("Synthetic local trim fixture")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?,
    )?;
    for _ in 0..100 {
        if area.join("worktree-path").is_file() {
            let listing = list()?;
            if !listing.status.success() {
                return Err(unsupported());
            }
            let listing = String::from_utf8_lossy(&listing.stdout);
            let thread = string_field(&listing, "threadId").ok_or_else(unsupported)?;
            let detail = Command::new(T3)
                .args([
                    "thread",
                    "show",
                    thread,
                    "--messages",
                    "8",
                    "--json",
                    "--base-dir",
                ])
                .arg(&runtime)
                .stdin(Stdio::null())
                .output()?;
            let body = String::from_utf8_lossy(&detail.stdout);
            if detail.status.success()
                && string_field(&body, "status") == Some("completed")
                && body.contains("DONE")
            {
                return Ok(());
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(io::Error::other("synthetic T3 turn did not complete"))
}

fn main() -> io::Result<()> {
    if env::args()
        .next()
        .is_some_and(|program| program.ends_with("codex"))
    {
        synthetic_peer()
    } else {
        bootstrap()
    }
}
