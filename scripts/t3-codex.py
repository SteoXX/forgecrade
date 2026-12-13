#!/usr/bin/python3
"""Constrain the Codex app-server spawned by the pinned T3 CLI."""
import asyncio
import ctypes
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import threading
from tempfile import mkdtemp
import time

ALLOWED_HOSTS = {b"chatgpt.com:443", b"auth.openai.com:443"}
WORKTREE = re.compile(r"factory-[a-f0-9-]+")
BRANCH = re.compile(r"factory/[a-f0-9-]{36}-(net-[12]|tax-[12]|total-[12]|review)")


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


async def proxy(path):
    os.umask(0o077)
    async with await asyncio.start_unix_server(connect_proxy, path=path, limit=8192) as server:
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
try:
    with socket.socket() as connection:
        connection.settimeout(1)
        assert connection.connect_ex(("127.0.0.1", 38192)) != 0
except PermissionError:
    pass
""",
            os.environ["FORGECRADE_WORKTREES"],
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

def namespace(root):
    root = Path(root)
    script = Path(__file__).resolve()
    invoice = Path(os.environ["FORGECRADE_INVOICE"])
    runtime = Path(os.environ["FORGECRADE_T3_HOME"])
    data = runtime.parent / "codex-data"
    data.mkdir(mode=0o700, exist_ok=True)
    shutil.copyfile(script.with_name("t3-codex-config.toml"), data / "config.toml")
    subprocess.run(["/usr/sbin/ip", "link", "set", "lo", "up"], check=True)
    mount("-t", "tmpfs", "-o", "mode=0755", "tmpfs", str(root))

    def bind(source, destination, writable=False):
        target = root / str(destination).lstrip("/")
        if Path(source).is_dir():
            target.mkdir(parents=True, exist_ok=True)
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.touch(exist_ok=True)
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
    bind(invoice / "repo", invoice / "repo")
    bind(runtime / "worktrees", runtime / "worktrees")
    bind(data, "/codex-data", writable=True)
    bind(os.environ["FORGECRADE_CODEX_AUTH"], "/codex-data/auth.json")
    bind(os.environ["FORGECRADE_PROXY_DIR"], "/egress")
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
        os.execve(binary, [binary, *args], {"PATH": "/usr/bin:/bin"})
    if "app-server" not in args:
        return 2

    runtime = Path(os.environ["FORGECRADE_T3_HOME"])
    root = runtime / "worktrees" / "repo"
    intervals = runtime.parent / "intervals"
    intervals.mkdir(mode=0o700, exist_ok=True)
    mountpoint = mkdtemp(prefix="mount-", dir=os.environ["FORGECRADE_PROXY_DIR"])
    child = spawn_codex(mountpoint)
    pending_threads = {}
    threads = {}
    active = {}
    lock = threading.Lock()

    def from_t3():
        try:
            for line in sys.stdin.buffer:
                message = json.loads(line)
                method = message.get("method")
                params = message.get("params")
                if method in {"thread/start", "thread/resume", "turn/start"}:
                    cwd = Path(params.get("cwd") or threads.get(params.get("threadId"), ""))
                    if cwd.parent != root or cwd.resolve(strict=True) != cwd or not WORKTREE.fullmatch(cwd.name):
                        raise ValueError("unscoped worktree")
                    branch = subprocess.check_output(
                        ["/usr/bin/git", "-C", str(cwd), "symbolic-ref", "--short", "HEAD"],
                        text=True, timeout=3,
                    ).strip()
                    if not BRANCH.fullmatch(branch):
                        raise ValueError("unscoped branch")
                    params.pop("sandbox", None)
                    params.pop("sandboxPolicy", None)
                    params["approvalPolicy"] = "never"
                    params["approvalsReviewer"] = "user"
                    if method == "turn/start":
                        fd = os.open(intervals / (cwd.name + ".started"), os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
                        with os.fdopen(fd, "w") as marker:
                            started = now()
                            marker.write(str(started))
                            marker.flush()
                            os.fsync(marker.fileno())
                        with lock:
                            active[params["threadId"]] = (cwd.name, started)
                        params["serviceTier"] = "default"
                        params["effort"] = "low"
                    else:
                        # Keep only the locally provisioned profile, including its denied paths.
                        params.pop("config", None)
                        params.pop("modelProvider", None)
                        params.pop("serviceTier", None)
                        with lock:
                            pending_threads[message["id"]] = str(cwd)
                child.stdin.write(json.dumps(message).encode() + b"\n")
                child.stdin.flush()
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
            child.terminate()
        finally:
            child.stdin.close()

    def terminate(_signal, _frame):
        child.terminate()

    signal.signal(signal.SIGTERM, terminate)
    threading.Thread(target=from_t3, daemon=True).start()
    try:
        for line in child.stdout:
            message = json.loads(line)
            method = message.get("method")
            with lock:
                cwd = pending_threads.pop(message.get("id"), None)
                if cwd and "result" in message:
                    result = message["result"]
                    if result["approvalPolicy"] != "never" or result["sandbox"]["type"] != "readOnly":
                        raise ValueError("unexpected tool permission")
                    threads[result["thread"]["id"]] = cwd
                if method == "turn/completed":
                    params = message["params"]
                    observed = active.pop(params["threadId"], None)
                    if observed and params["turn"]["status"] == "completed":
                        name, started = observed
                        with (intervals / (name + ".json")).open("x") as output:
                            json.dump({"startedAt": started, "completedAt": now()}, output)
                            output.flush()
                            os.fsync(output.fileno())
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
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
