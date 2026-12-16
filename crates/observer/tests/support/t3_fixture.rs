use std::{env, fs, io, net::TcpListener, path::Path};

fn error() -> io::Error {
    io::Error::other("unexpected fixture command")
}

fn run() -> io::Result<()> {
    let owned: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = owned.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version"] => println!("t3 v0.1.16"),
        ["thread", "list" | "show" | "start", "--help"] => {
            println!(
                "FLAGS\n  --base-dir\n  --json\n  --project\n  --messages\n  --title\n  --branch\n  --worktree\n  --provider\n  --model\n  --option"
            );
        }
        [
            "--mode=desktop",
            "--host=127.0.0.1",
            "--port=38241",
            "--no-browser",
            "--base-dir",
            runtime,
        ] => {
            let runtime = Path::new(runtime);
            let host_devices = fs::read_to_string("/proc/net/dev")?;
            if host_devices
                .lines()
                .skip(2)
                .any(|line| !line.trim_start().starts_with("lo:"))
                || ["/control", "/broker", "/egress"]
                    .iter()
                    .any(|name| Path::new(name).exists())
                || env::var("HOME").ok().as_deref() != Some("/tmp/forgecrade-observer-home")
                || Path::new("/usr/bin/codex").exists()
                || Path::new("/usr/local/bin/codex").exists()
                || fs::write(".git/should-remain-readonly", b"no").is_ok()
                || fs::write(runtime.join("worktrees/should-remain-readonly"), b"no").is_ok()
                || runtime
                    .ancestors()
                    .any(|folder| folder.join("state.sqlite").exists())
            {
                return Err(error());
            }
            fs::write(runtime.join("overlay-only"), "exists inside the snapshot")?;
            for connection in TcpListener::bind("127.0.0.1:38241")?.incoming() {
                let _ = connection?;
            }
        }
        [
            "thread",
            "list",
            "--project",
            project,
            "--json",
            "--base-dir",
            runtime,
        ] if env::current_dir()? == Path::new(project) => {
            print!(
                "{}",
                fs::read_to_string(Path::new(runtime).join("fixture-list.json"))?
            );
        }
        [
            "thread",
            "show",
            "thread",
            "--messages",
            "8",
            "--json",
            "--base-dir",
            runtime,
        ] => {
            print!(
                "{}",
                fs::read_to_string(Path::new(runtime).join("fixture-detail.json"))?
            );
        }
        _ => return Err(error()),
    }
    Ok(())
}

fn main() -> io::Result<()> {
    run()
}
