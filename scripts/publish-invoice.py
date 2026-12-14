"""Publish only while the flat fixture checkouts still match the approved snapshot."""
import json
import os
import subprocess
import sys
import time


def unchanged(snapshot):
    try:
        for path, version in snapshot:
            stat = os.lstat(path)
            if version != [str(stat.st_dev), str(stat.st_ino), str(stat.st_ctime_ns)]:
                return False
    except OSError:
        return False
    return True


def publish(request):
    git = ["git", *request["options"], "update-ref", "--no-deref"]
    snapshot = request["snapshot"]
    prefix = "Minutes " if request.get("project") == "minutes" else "forgecrade-"
    args = [*git, "--create-reflog", "-m", prefix + request["gate"], "--stdin"]
    # The Coda caller keeps its directory flock across coordinator death.
    inherited = (3,) if request.get("inheritLock") else ()
    with subprocess.Popen(
        args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, pass_fds=inherited
    ) as tx:
        def command(text, expected):
            tx.stdin.write((text + "\n").encode())
            tx.stdin.flush()
            if tx.stdout.readline() != (expected + ": ok\n").encode():
                raise RuntimeError("Git transaction rejected")

        command("start", "start")
        command(request["updates"] + "\nprepare", "prepare")
        # Git now holds all ref locks. Include directory versions to catch creation,
        # removal and rename, even changes reverted since the approval check.
        if not unchanged(snapshot) or time.time_ns() // 1000000 >= request["expiresAt"]:
            command("abort", "abort")
            return 2
        command("commit", "commit")
    # The coordinator checks the durable approval snapshot even after a crash.
    return tx.returncode


if __name__ == "__main__":
    sys.exit(publish(json.load(sys.stdin)))
