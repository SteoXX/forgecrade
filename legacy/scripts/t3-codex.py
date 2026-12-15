#!/usr/bin/python3
"""Constrain the Codex app-server spawned by the pinned T3 CLI."""
import asyncio
import ctypes
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import threading
from tempfile import TemporaryDirectory, mkdtemp
import time

ALLOWED_HOSTS = {b"chatgpt.com:443", b"auth.openai.com:443"}
WORKTREE = re.compile(r"factory-[a-f0-9-]+")


def record(value):
    if not isinstance(value, dict):
        raise ValueError("invalid protocol object")
    return value


def identifier(value):
    if not isinstance(value, str) or not value:
        raise ValueError("invalid protocol identifier")
    return value


def frame(line):
    message = record(json.loads(line))
    if "method" in message:
        identifier(message["method"])
    if "id" in message and type(message["id"]) not in (str, int):
        raise ValueError("invalid request id")
    return message


def request_scope(message, threads):
    # Consumed fields of 0.177.1 ThreadStart/ResumeParams and TurnStartParams.
    params = record(message.get("params"))
    method = message["method"]
    if "id" not in message:
        raise ValueError("missing request id")
    thread = params.get("threadId")
    if thread is not None or method != "thread/start":
        identifier(thread)
    if method == "turn/start":
        inputs = params.get("input")
        if not isinstance(inputs, list) or not inputs:
            raise ValueError("invalid turn inputs")
        for item in inputs:
            if record(item).get("type") != "text" or not isinstance(item.get("text"), str):
                raise ValueError("unexpected fixture input")
        if thread not in threads:
            raise ValueError("unbound thread")
    cwd = params.get("cwd")
    if cwd is None:
        cwd = threads.get(thread)
    if thread in threads and threads[thread] != cwd:
        raise ValueError("changed worktree")
    return Path(identifier(cwd))


def thread_result(message, writable=False):
    result = record(message.get("result"))
    if result.get("approvalPolicy") != "never" or record(result.get("sandbox")).get("type") != ("workspaceWrite" if writable else "readOnly"):
        raise ValueError("unexpected tool permission")
    return identifier(record(result.get("thread")).get("id"))


def turn_event(message):
    params = record(message.get("params"))
    turn = record(params.get("turn"))
    status = turn.get("status")
    allowed = ("inProgress",) if message["method"] == "turn/started" else ("completed", "failed", "interrupted")
    if status not in allowed:
        raise ValueError("unexpected turn status")
    return identifier(params.get("threadId")), identifier(turn.get("id")), status


def check_branch(branch, cwd):
    # Compare against the exact branch authorized by the planner before dispatch.
    key = branch.removeprefix("factory/").replace("/", "-")
    if not re.fullmatch(r"[a-z0-9-]{1,80}", key):
        raise ValueError("invalid branch key")
    directory = Path(os.environ["FORGECRADE_INVOICE"]) / "t3-receipts"
    scope = record(json.loads((directory / (key + ".preflight")).read_bytes()))
    intent = record(json.loads((directory / (key + ".intent")).read_bytes()))
    if scope.pop("branch", None) != branch or scope != intent or intent.get("key") != key:
        raise ValueError("unscoped branch")
    head = subprocess.check_output(
        ["/usr/bin/git", "-C", str(cwd), "rev-parse", "--verify", "HEAD"],
        text=True, timeout=3,
    ).strip()
    if not re.fullmatch(r"[a-f0-9]{40}", head) or head != intent.get("sha"):
        raise ValueError("unexpected worktree HEAD")
    if branch.endswith("/solo") and head != "067043b33c85fa9af8893f79bed14a6899802221":
        raise ValueError("unexpected benchmark base")
    marker = directory / (key[:36] + ".cancel")
    if marker.exists():
        raise ValueError("cancelled run")
    return marker


async def bridge(reader, writer, target, target_writer):
    async def pump(source, sink):
        try:
            while data := await source.read(65536):
                sink.write(data)
                await sink.drain()
        finally:
            sink.close()
    await asyncio.gather(pump(reader, target_writer), pump(target, writer), return_exceptions=True)


async def connect_proxy(reader, writer):
    try:
        headers = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
        method, authority, version = headers.split(b"\r\n", 1)[0].split(b" ")
        if method != b"CONNECT" or authority not in ALLOWED_HOSTS or version != b"HTTP/1.1":
            writer.write(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
            await writer.drain()
            return
        host = authority[:-4].decode("ascii")
        peer, remote = await asyncio.wait_for(asyncio.open_connection(host, 443), 10)
        writer.write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        await writer.drain()
        await bridge(reader, writer, peer, remote)
    except (OSError, EOFError, ValueError, TimeoutError, asyncio.LimitOverrunError):
        pass
    finally:
        writer.close()


async def broker(reader, writer):
    child = None
    try:
        args = json.loads(await asyncio.wait_for(reader.readline(), 3))
        if args not in (["--version"], ["-V"], ["app-server", "--help"], ["app-server"]):
            return
        child = await asyncio.create_subprocess_exec(
            "/usr/bin/python3", str(Path(__file__).resolve()), *args,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        )
        await bridge(reader, writer, child.stdout, child.stdin)
    except (OSError, ValueError, TimeoutError):
        pass
    finally:
        writer.close()
        if child and child.returncode is None:
            child.terminate()
            await child.wait()


async def proxy(path):
    os.umask(0o077)
    control = Path(path).parent / "broker" / "codex.sock"
    async with await asyncio.start_unix_server(broker, path=control, limit=1024), \
            await asyncio.start_unix_server(connect_proxy, path=path, limit=8192) as server:
        await server.serve_forever()


async def relay_start():
    async def relay(reader, writer):
        try:
            peer, outbound = await asyncio.open_unix_connection("/egress/proxy.sock")
            await bridge(reader, writer, peer, outbound)
        except OSError:
            pass
        finally:
            writer.close()
    server = await asyncio.start_server(relay, "127.0.0.1", 38192)
    async with server:
        # Verify the same profile the app-server will use before accepting frames.
        check = await asyncio.create_subprocess_exec(
            "/runtime/codex-native", "sandbox", "-P", "forgecrade_read", "--",
            "/usr/bin/python3", "-c",
            """
import os
import socket
import sys

try:
    fd = os.open("/codex-data/auth.json", os.O_RDONLY)
except PermissionError:
    pass
else:
    os.close(fd)
    raise SystemExit(1)
assert not os.access(sys.argv[1], os.W_OK)
if sys.argv[2]:
    checkout = sys.argv[2]
    assert not os.access(checkout, os.W_OK)
    role = sys.argv[3]
    names = ("format.mjs", "format.test.mjs") if role in ("minutes", "inspect") else ("index.mjs", "index.test.mjs")
    for name in names:
        path = os.path.join(checkout, name)
        assert os.access(path, os.R_OK)
        writable = role in ("minutes", "solo") or (role == "module" and name == "index.mjs") or (
            role == "examples" and name == "index.test.mjs")
        assert os.access(path, os.W_OK) == writable
try:
    with socket.socket() as connection:
        connection.settimeout(1)
        assert connection.connect_ex(("127.0.0.1", 38192)) != 0
except PermissionError:
    pass
""",
            os.environ["FORGECRADE_WORKTREES"], os.environ["FORMAT_PATH"], os.environ["FORMAT_ROLE"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        )
        if await asyncio.wait_for(check.wait(), 10) != 0:
            return 1
        child = await asyncio.create_subprocess_exec(
            "/runtime/codex-native", "app-server", "--strict-config", "--stdio",
            stdin=0, stdout=1, stderr=2,
        )
        return await child.wait()


def mount(*args):
    subprocess.run(["/usr/bin/mount", *args], check=True)

def file_grants(role):
    if role in ("minutes", "inspect"):
        return {name: role == "minutes" for name in ("format.mjs", "format.test.mjs")}
    if role == "solo":
        return {"index.mjs": True, "index.test.mjs": True}
    if role in ("module", "examples", "audit", "suggest"):
        return {"index.mjs": role == "module", "index.test.mjs": role == "examples"}
    raise ValueError("invalid checkout role")


def format_checkout(runtime, role):
    if role not in ("minutes", "inspect", "module", "examples", "audit", "suggest", "solo"):
        raise ValueError("invalid format role")
    root = runtime / "worktrees" / "repo"
    checkouts = list(root.glob("factory-*"))
    if not checkouts:
        return None  # Discovery has no writable mount.
    cwd, = checkouts
    if not WORKTREE.fullmatch(cwd.name) or cwd.resolve(strict=True) != cwd:
        raise ValueError("unexpected checkout")
    branch = subprocess.check_output(
        ["/usr/bin/git", "-C", str(cwd), "symbolic-ref", "--short", "HEAD"],
        text=True, timeout=3,
    ).strip()
    if not branch.endswith("/" + role):
        raise ValueError("unexpected role")
    check_branch(branch, cwd)
    return cwd


def namespace(root):
    root = Path(root)
    script = Path(__file__).resolve()
    invoice = Path(os.environ["FORGECRADE_INVOICE"])
    runtime = Path(os.environ["FORGECRADE_T3_HOME"])
    data = runtime.parent / "codex-data"
    data.mkdir(mode=0o700, exist_ok=True)
    role = os.environ.get("FORGECRADE_FORMAT_ROLE")
    checkout = format_checkout(runtime, role) if role else None
    profile = script.with_name("t3-codex-config.toml").read_text()
    if checkout and any(file_grants(role).values()):
        profile = profile.replace('":root" = "read"', '":root" = "read"\n' +
                                  json.dumps(str(checkout)) + ' = "write"')
    (data / "config.toml").write_text(profile)
    subprocess.run(["/usr/sbin/ip", "link", "set", "lo", "up"], check=True)
    mount("-t", "tmpfs", "-o", "mode=0755", "tmpfs", str(root))

    def bind(source, destination, writable=False):
        target = root / str(destination).lstrip("/")
        if Path(source).is_dir():
            target.mkdir(parents=True, exist_ok=True)
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            if not target.exists():
                target.touch()
        mount("--bind", str(source), str(target))
        if not writable:
            mount("-o", "remount,bind,ro", str(target))

    bind("/usr", "/usr")
    for directory in ("bin", "lib", "lib64"):
        (root / directory).symlink_to("usr/" + directory)
    for device in ("null", "zero", "random", "urandom", "full", "tty"):
        bind("/dev/" + device, "/dev/" + device, writable=True)
    bind("/etc/ssl/certs", "/etc/ssl/certs")
    binary = Path(os.environ["FORGECRADE_CODEX_BINARY"])
    bind(binary, "/runtime/codex-native")
    bind(binary.with_name("codex-code-mode-host"), "/runtime/codex-code-mode-host")
    if not role:
        bind(invoice / "repo", invoice / "repo")
        bind(runtime / "worktrees", runtime / "worktrees")
    elif checkout:
        # Never expose .git, the original checkout or another role's files.
        target = root / str(checkout).lstrip("/")
        target.mkdir(parents=True)
        for name in file_grants(role):
            (target / name).touch()
        # Empty mount targets for Codex's protected paths on the read-only directory.
        for protected in (".git", ".codex", ".agents", ".aws", ".ssh", ".gnupg"):
            (target / protected).mkdir()
        mount("--bind", str(target.parent), str(target.parent))
        mount("-o", "remount,bind,ro", str(target.parent))
        for name, writable in file_grants(role).items():
            source = checkout / name
            if source.is_symlink() or not source.is_file() or source.stat().st_nlink != 1:
                raise ValueError("unexpected source")
            bind(source, source, writable=writable)

    bind(data, "/codex-data", writable=True)
    bind(os.environ["FORGECRADE_CODEX_AUTH"], "/codex-data/auth.json")
    bind(Path(os.environ["FORGECRADE_PROXY_DIR"]) / "proxy.sock", "/egress/proxy.sock")
    bind(script, "/runtime/guard.py")
    for directory in ("sandbox-home", "proc", "tmp", "old"):
        (root / directory).mkdir()
    (root / "tmp").chmod(0o1777)
    mount("-t", "proc", "proc", str(root / "proc"))

    os.chdir(root)
    subprocess.run(["/usr/bin/pivot_root", ".", "old"], check=True)
    os.chdir("/")
    if ctypes.CDLL(None, use_errno=True).umount2(b"/old", 2) != 0:
        raise OSError("Original root still mounted")
    os.rmdir("/old")

    argv = [
        "/usr/bin/setpriv", "--inh-caps=-all", "--ambient-caps=-all",
        "--no-new-privs", "/usr/bin/python3", "/runtime/guard.py", "relay",
    ]
    os.execve(argv[0], argv, {
        "PATH": "/usr/bin:/bin", "HOME": "/sandbox-home", "CODEX_HOME": "/codex-data",
        "LANG": "C.UTF-8", "FORGECRADE_WORKTREES": str(runtime / "worktrees"),
        "FORMAT_PATH": str(checkout or ""), "FORMAT_ROLE": role or "",
        "HTTPS_PROXY": "http://127.0.0.1:38192",
        "https_proxy": "http://127.0.0.1:38192",
        "SSL_CERT_FILE": "/etc/ssl/certs/ca-certificates.crt",
    })


def spawn_codex(mountpoint):
    script = Path(__file__).resolve()
    return subprocess.Popen(
        [
            "/usr/bin/unshare", "--user", "--map-current-user", "--keep-caps",
            "--net", "--mount", "--pid", "--ipc", "--uts", "--fork", "--kill-child",
            "/usr/bin/python3", str(script), "namespace", mountpoint,
        ],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )


def now():
    return time.time_ns() // 1_000_000


def isolated_codex():
    args = sys.argv[1:]
    if args in (["--version"], ["-V"], ["app-server", "--help"]):
        binary = os.environ["FORGECRADE_CODEX_BINARY"]
        # Like the direct version check, discovery must not leave helpers in T3 state.
        with TemporaryDirectory(prefix="forgecrade-version-") as probe:
            try:
                return subprocess.run(
                    [binary, *args], cwd=probe, stdin=subprocess.DEVNULL,
                    env={"PATH": "/usr/bin:/bin", "HOME": probe, "LANG": "C.UTF-8"},
                    timeout=5,
                ).returncode
            except subprocess.TimeoutExpired:
                return 124
    if "app-server" not in args:
        return 2

    runtime = Path(os.environ["FORGECRADE_T3_HOME"])
    root = runtime / "worktrees" / "repo"
    intervals = runtime.parent / "intervals"
    intervals.mkdir(mode=0o700, exist_ok=True)
    mountpoint = mkdtemp(prefix="mount-", dir=os.environ["FORGECRADE_PROXY_DIR"])
    role = os.environ.get("FORGECRADE_FORMAT_ROLE")
    scoped = format_checkout(runtime, role) if role else None
    child = spawn_codex(mountpoint)
    pending_threads = {}
    threads = {}
    active = {}
    lock = threading.Lock()
    writes = threading.Lock()
    markers = {}
    interrupts = set()

    def send(message):
        with writes:
            child.stdin.write(json.dumps(message).encode() + b"\n")
            child.stdin.flush()

    def interrupt_cancelled():
        while child.poll() is None:
            time.sleep(.1)
            with lock:
                for thread, (_, turn, _) in active.items():
                    request_id = "forgecrade-interrupt-" + str(turn)
                    if turn and request_id not in interrupts and markers[thread].exists():
                        interrupts.add(request_id)
                        send({"method": "turn/interrupt", "id": request_id,
                              "params": {"threadId": thread, "turnId": turn}})

    def from_t3():
        try:
            for line in sys.stdin.buffer:
                message = frame(line)
                method = message.get("method")
                params = message.get("params")
                if method in {"thread/start", "thread/resume", "turn/start"}:
                    cwd = request_scope(message, threads)
                    if cwd.parent != root or cwd.resolve(strict=True) != cwd or not WORKTREE.fullmatch(cwd.name):
                        raise ValueError("unscoped worktree")
                    branch = subprocess.check_output(
                        ["/usr/bin/git", "-C", str(cwd), "symbolic-ref", "--short", "HEAD"],
                        text=True, timeout=3,
                    ).strip()
                    if role and (scoped != cwd or not branch.endswith("/" + role)):
                        raise ValueError("mismatched format role")
                    marker = check_branch(branch, cwd)
                    params.pop("sandbox", None)
                    params.pop("sandboxPolicy", None)
                    params["approvalPolicy"] = "never"
                    params["approvalsReviewer"] = "user"
                    if method == "turn/start":
                        with lock:
                            if params["threadId"] in active:
                                raise ValueError("duplicate turn")
                            markers[params["threadId"]] = marker
                            active[params["threadId"]] = (cwd.name, None, None)
                        params["serviceTier"] = "default"
                        params["effort"] = "low"
                    else:
                        # Keep only the locally provisioned profile, including its denied paths.
                        params.pop("config", None)
                        params.pop("modelProvider", None)
                        params.pop("serviceTier", None)
                        with lock:
                            pending_threads[message["id"]] = str(cwd)
                send(message)
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
            child.terminate()
        finally:
            child.stdin.close()

    def terminate(_signal, _frame):
        child.terminate()

    signal.signal(signal.SIGTERM, terminate)
    threading.Thread(target=from_t3, daemon=True).start()
    threading.Thread(target=interrupt_cancelled, daemon=True).start()
    try:
        for line in child.stdout:
            message = frame(line)
            method = message.get("method")
            with lock:
                if message.get("id") in interrupts:
                    continue
                cwd = pending_threads.pop(message.get("id"), None)
                if cwd and "result" in message:
                    threads[thread_result(message, role in ("minutes", "module", "examples", "solo"))] = cwd
                if method in ("turn/started", "turn/completed"):
                    thread, turn, status = turn_event(message)
                    if thread not in active:
                        raise ValueError("unbound turn")
                    name, expected, started = active[thread]
                    if method == "turn/started":
                        if expected is not None:
                            raise ValueError("duplicate turn start")
                        started = now()
                        with (intervals / (name + ".started")).open("x") as marker:
                            marker.write(str(started))
                            marker.flush()
                            os.fsync(marker.fileno())
                        active[thread] = (name, turn, started)
                    elif expected != turn or started is None:
                        raise ValueError("unconfirmed turn")
                    elif status != "completed":
                        del active[thread]
                    else:
                        del active[thread]
                        with (intervals / (name + ".json")).open("x") as output:
                            json.dump({"startedAt": started, "completedAt": now()}, output)
                            output.flush()
                            os.fsync(output.fileno())
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
    except (ValueError, KeyError, TypeError):
        return 1
    finally:
        if child.poll() is None:
            child.terminate()
        result = child.wait()
        try:
            Path(mountpoint).rmdir()
        except FileNotFoundError:
            pass
    return result


if __name__ == "__main__":
    if sys.argv[1:2] in (["proxy"], ["serve"]):
        parent = os.getppid()
        if parent == 1 or ctypes.CDLL(None).prctl(1, signal.SIGTERM, 0, 0, 0) != 0 or os.getppid() != parent:
            sys.exit(1)
    if len(sys.argv) == 3 and sys.argv[1] == "proxy":
        asyncio.run(proxy(sys.argv[2]))
    elif len(sys.argv) >= 3 and sys.argv[1] == "serve":
        os.execv(sys.argv[2], sys.argv[2:])
    elif len(sys.argv) == 3 and sys.argv[1] == "namespace":
        namespace(sys.argv[2])
    elif sys.argv[1:] == ["relay"]:
        sys.exit(asyncio.run(relay_start()))
    else:
        sys.exit(isolated_codex())
