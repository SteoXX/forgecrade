"""Publish only while the flat Invoice Toy checkouts still match the approved snapshot."""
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
    with subprocess.Popen([*git, "--stdin"], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as tx:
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
            return False
        command("commit", "commit")
    if tx.returncode:
        return False
    if unchanged(snapshot):
        return True
    # A non-cooperating writer raced the commit itself. Never remove a replacement.
    subprocess.run([*git, "-d", request["destination"], request["sha"]], check=True)
    return False


if __name__ == "__main__":
    sys.exit(0 if publish(json.load(sys.stdin)) else 1)
