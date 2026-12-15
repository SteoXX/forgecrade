#!/usr/bin/python3
"""Private control socket for T3. Only the Codex stdio bridge crosses the sandbox."""
import asyncio
import json
import os
import re
from pathlib import Path
import socket
import subprocess
import sys
import threading
import time

CONTROL = "/control/cli.sock"
RUNTIME = os.environ.get("FORGECRADE_T3_HOME")
T3 = "/opt/t3/t3"


def shim():
    # Keep auth, host binaries and the HTTPS proxy outside T3's mount namespace.
    with socket.socket(socket.AF_UNIX) as peer:
        peer.connect("/broker/codex.sock")
        args = sys.argv[1:]
        if args in (["--version"], ["-V"], ["app-server", "--help"]):
            peer.sendall(json.dumps(args).encode() + b"\n")
        elif "app-server" in args:
            peer.sendall(b'["app-server"]\n')
        else:
            return 2

        def send():
            try:
                while data := os.read(0, 65536):
                    peer.sendall(data)
                peer.shutdown(socket.SHUT_WR)
            except OSError:
                pass

        threading.Thread(target=send, daemon=True).start()
        while data := peer.recv(65536):
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()
    return 0


def valid_lease(lease):
    return (isinstance(lease, dict) and type(lease.get("token")) is int and
            lease["token"] > 0 and type(lease.get("expiresAt")) is int and
            time.time_ns() // 1000000 < lease["expiresAt"])


async def cli(reader, writer):
    child = None
    try:
        args = json.loads(await asyncio.wait_for(reader.readline(), 3))
        if not isinstance(args, list) or not all(isinstance(s, str) for s in args):
            return
        if args[:2] not in (["thread", "list"], ["thread", "show"], ["thread", "start"]):
            return
        if args[:2] == ["thread", "start"]:
            writer.write(b"authorize\n")
            await writer.drain()
            lease = json.loads(await asyncio.wait_for(reader.readline(), 3))
            if not valid_lease(lease) or reader.at_eof():
                return
        child = await asyncio.create_subprocess_exec(
            T3, *args, "--base-dir", RUNTIME, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        )
        output, _ = await asyncio.wait_for(child.communicate(), 14)
        if child.returncode == 0 and len(output) <= 256000:
            writer.write(output)
            await writer.drain()
    except (ValueError, OSError, TimeoutError):
        pass
    finally:
        if child and child.returncode is None:
            child.kill()
            await child.wait()
        writer.close()


async def inspect_saved(title, listing):
    # No socket, launcher, broker, model or credentials are mounted in this mode.
    rows = json.loads(listing)
    if not isinstance(rows, list) or not all(isinstance(row, dict) for row in rows):
        return 1
    matches = [row for row in rows if row.get("title") == title]
    detail = None
    if len(matches) == 1:
        target = matches[0].get("threadId")
        if (not isinstance(target, str) or not re.fullmatch(r"[a-zA-Z0-9:%][a-zA-Z0-9:%-]{0,99}", target)
                or sum(row.get("threadId") == target for row in rows) != 1):
            return 1
        child = await asyncio.create_subprocess_exec(
            T3, "thread", "show", target, "--messages", "8", "--json", "--base-dir", RUNTIME,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL,
        )
        data, _ = await asyncio.wait_for(child.communicate(), 14)
        if child.returncode != 0 or len(data) > 256000:
            return 1
        detail = json.loads(data)
    print(json.dumps([rows, detail]))
    return 0


async def serve(observe=None):
    # The control process and every T3 invocation inherit this same namespace.
    outside = Path(RUNTIME).parent
    if (socket.if_nameindex() != [(1, "lo")] or
            any((outside / name).exists() for name in ("state.sqlite", "codex-data", "intervals")) or
            Path("/egress/proxy.sock").exists() or os.access(T3, os.W_OK)):
        raise RuntimeError("Unexpected sandbox")
    if subprocess.check_output([T3, "--version"], timeout=5).strip() != b"t3 v0.1.16":
        raise RuntimeError("Unsupported T3 release")
    process = await asyncio.create_subprocess_exec(
        T3, "--mode=desktop", "--host=127.0.0.1", "--port=38241",
        "--no-browser", "--base-dir", RUNTIME,
        *([] if observe else ["--auto-bootstrap-project-from-cwd"]),
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    for _ in range(100):
        if process.returncode is not None:
            return 1
        try:
            _, writer = await asyncio.open_connection("127.0.0.1", 38241)
            writer.close()
            break
        except OSError:
            await asyncio.sleep(.1)
    else:
        return 1
    # The listening socket can precede T3's CLI discovery record.
    for _ in range(25):
        probe = await asyncio.create_subprocess_exec(
            T3, "thread", "list", "--project", os.getcwd(), "--json", "--base-dir", RUNTIME,
            stdout=subprocess.PIPE if observe else subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        listing, _ = await asyncio.wait_for(probe.communicate(), 4)
        if probe.returncode == 0:
            if observe:
                if len(listing) > 256000:
                    return 1
                return await inspect_saved(observe, listing)
            break
        await asyncio.sleep(.2)
    else:
        return 1
    async with await asyncio.start_unix_server(cli, CONTROL):
        return await process.wait()


if __name__ == "__main__":
    if Path(sys.argv[0]).name == "codex":
        sys.exit(shim())
    if len(sys.argv) == 3 and sys.argv[1] == "--observe":
        if not re.fullmatch(r"forgecrade [0-9a-f-]{36}-(module|examples) [0-9a-f]{40}", sys.argv[2]):
            sys.exit(2)
        sys.exit(asyncio.run(serve(sys.argv[2])))
    if len(sys.argv) != 1:
        sys.exit(2)
    sys.exit(asyncio.run(serve()))
