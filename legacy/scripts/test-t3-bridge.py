"""Offline checks for fields consumed from the pinned Codex app-server protocol."""
from pathlib import Path
import json
import os
import runpy
import subprocess
import tempfile
import time
from unittest.mock import patch
import unittest

bridge = runpy.run_path(str(Path(__file__).with_name("t3-codex.py")))


class BridgeTests(unittest.TestCase):
    def test_discovery_uses_disposable_home_and_cwd(self):
        script = Path(__file__).resolve().with_name("t3-codex.py")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state = root / "state"
            state.mkdir()
            peer = root / "peer"
            peer.write_text("""#!/usr/bin/python3
import json, os, sys
from pathlib import Path
assert Path.cwd() == Path.home()
assert "FORGECRADE_CODEX_AUTH" not in os.environ
Path(".codex").mkdir()
Path(".codex/helper").write_text("synthetic")
print(json.dumps([str(Path.cwd()), sys.argv[1:]]))
sys.exit(3 if sys.argv[1:] == ["-V"] else 0)
""")
            peer.chmod(0o700)
            seen = set()
            for args in (["--version"], ["-V"], ["app-server", "--help"]):
                with self.subTest(args=args):
                    result = subprocess.run(
                        ["/usr/bin/python3", str(script), *args], cwd=state,
                        env={"HOME": str(state), "FORGECRADE_CODEX_BINARY": str(peer),
                             "FORGECRADE_CODEX_AUTH": "synthetic"},
                        capture_output=True, timeout=10,
                    )
                    self.assertEqual(result.returncode, 3 if args == ["-V"] else 0)
                    probe, forwarded = json.loads(result.stdout)
                    self.assertEqual(forwarded, args)
                    self.assertNotEqual(Path(probe), state)
                    self.assertFalse(Path(probe).exists())
                    self.assertEqual(list(state.iterdir()), [])
                    seen.add(probe)
            self.assertEqual(len(seen), 3)

    def test_application_grants(self):
        grants = bridge["file_grants"]
        self.assertEqual(grants("module"), {"index.mjs": True, "index.test.mjs": False})
        self.assertEqual(grants("examples"), {"index.mjs": False, "index.test.mjs": True})
        self.assertEqual(grants("solo"), {"index.mjs": True, "index.test.mjs": True})
        self.assertFalse(any(grants("audit").values()))
        self.assertEqual(grants("suggest"), {"index.mjs": False, "index.test.mjs": False})
        self.assertFalse(any(grants("inspect").values()))
        with self.assertRaises(ValueError):
            grants("unknown")

    def test_minutes_expiry_with_refs_locked(self):
        publish = runpy.run_path(str(Path(__file__).with_name("publish-invoice.py")))["publish"]
        with tempfile.TemporaryDirectory() as repo, patch.dict(os.environ, {
            "PATH": "/usr/bin:/bin", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1",
        }, clear=True):
            options = ["-C", repo, "-c", "user.name=Minutes", "-c", "user.email=minutes@example.invalid"]
            def git(*args):
                return subprocess.check_output(["git", *options, *args], text=True).strip()

            git("init", "--template=", "-q", "-b", "main")
            git("commit", "-qm", "seed", "--allow-empty")
            target = "refs/forgecrade/private/minutes"
            sha = git("rev-parse", "HEAD")
            request = {
                "project": "minutes", "gate": "example", "options": options,
                "updates": f"verify refs/heads/main {sha}\ncreate {target} {sha}",
                "snapshot": [], "expiresAt": 2000,
            }

            def at_expiry():
                self.assertTrue((Path(repo) / ".git" / (target + ".lock")).exists())
                return 2000 * 1000000

            with patch("time.time_ns", side_effect=at_expiry) as clock:
                self.assertEqual(publish(request), 2)
                clock.assert_called_once()
            self.assertEqual(git("for-each-ref", target), "")
            self.assertFalse((Path(repo) / ".git" / (target + ".lock")).exists())

    def test_dispatch_deadline(self):
        valid = runpy.run_path(str(Path(__file__).with_name("t3-private.py")))["valid_lease"]
        now = time.time_ns() // 1000000
        self.assertTrue(valid({"token": 4, "expiresAt": now + 8000}))
        for invalid in (None, {}, {"token": 4, "expiresAt": now}, {"token": 0, "expiresAt": now + 8000}):
            self.assertFalse(valid(invalid))

    def test_wrong_head_or_cancel_blocks_the_turn(self):
        with tempfile.TemporaryDirectory() as root, patch.dict(os.environ, FORGECRADE_INVOICE=root):
            directory = Path(root) / "t3-receipts"
            directory.mkdir()
            run = "12345678-1234-4234-8234-123456789abc"
            branch = "factory/" + run + "/net-1"
            key = run + "-net-1"
            intent = {"key": key, "sha": "a" * 40}
            (directory / (key + ".intent")).write_text(json.dumps(intent))
            (directory / (key + ".preflight")).write_text(json.dumps({**intent, "branch": branch}))
            with patch("subprocess.check_output", return_value="b" * 40):
                with self.assertRaisesRegex(ValueError, "HEAD"):
                    bridge["check_branch"](branch, root)
            with patch("subprocess.check_output", return_value=intent["sha"]):
                marker = bridge["check_branch"](branch, root)
                marker.touch()
                with self.assertRaisesRegex(ValueError, "cancelled"):
                    bridge["check_branch"](branch, root)

    def test_single_author_requires_pinned_catalog(self):
        with tempfile.TemporaryDirectory() as root, patch.dict(os.environ, FORGECRADE_INVOICE=root):
            directory = Path(root) / "t3-receipts"
            directory.mkdir()
            run = "12345678-1234-4234-8234-123456789abc"
            key = run + "-solo"
            branch = "factory/" + run + "/solo"
            for sha in ("a" * 40, "067043b33c85fa9af8893f79bed14a6899802221"):
                intent = {"key": key, "sha": sha}
                (directory / (key + ".intent")).write_text(json.dumps(intent))
                (directory / (key + ".preflight")).write_text(json.dumps({**intent, "branch": branch}))
                with patch("subprocess.check_output", return_value=sha):
                    if sha == "a" * 40:
                        with self.assertRaisesRegex(ValueError, "benchmark base"):
                            bridge["check_branch"](branch, root)
                    else:
                        self.assertEqual(bridge["check_branch"](branch, root), directory / (run + ".cancel"))

    def test_invalid_frame(self):
        for line in (b"[]", b"null", b'{"method":[]}', b'{"id":{}}'):
            with self.assertRaises(ValueError):
                bridge["frame"](line)

    def test_request_binding(self):
        request = {"id": 1, "method": "turn/start"}
        params = {"threadId": "thread", "input": [{"type": "text", "text": "fixture"}]}
        threads = {"thread": "/fixture"}
        self.assertEqual(bridge["request_scope"]({**request, "params": params}, threads), Path("/fixture"))
        for invalid in (None, [], {}, {**params, "cwd": "/other"}, {**params, "input": [None]},
                        {**params, "threadId": "other"}, {**params, "threadId": []}):
            with self.assertRaises(ValueError):
                bridge["request_scope"]({**request, "params": invalid}, threads)

    def test_permissions(self):
        result = {"approvalPolicy": "never", "sandbox": {"type": "readOnly"}, "thread": {"id": "t"}}
        self.assertEqual(bridge["thread_result"]({"result": result}), "t")
        writable = {**result, "sandbox": {"type": "workspaceWrite"}}
        self.assertEqual(bridge["thread_result"]({"result": writable}, True), "t")
        with self.assertRaises(ValueError):
            bridge["thread_result"]({"result": result}, True)
        for bad in (None, [], "unexpected", {"type": "workspaceWrite"}):
            with self.assertRaises(ValueError):
                bridge["thread_result"]({"result": {**result, "sandbox": bad}})

    def test_minutes_role_binding(self):
        with tempfile.TemporaryDirectory() as runtime:
            root = Path(runtime)
            checkout = root / "worktrees" / "repo" / "factory-1234"
            checkout.mkdir(parents=True)
            with patch("subprocess.check_output", return_value="factory/id/minutes"):
                with self.assertRaisesRegex(ValueError, "role"):
                    bridge["format_checkout"](root, "inspect")
            (checkout.parent / "factory-4567").mkdir()
            with self.assertRaises(ValueError):
                bridge["format_checkout"](root, "minutes")

    def test_provider_notifications(self):
        for method, status in (("turn/started", "inProgress"), ("turn/completed", "completed")):
            params = {"threadId": "t", "turn": {"id": "turn", "status": status}}
            event = {"method": method, "params": params}
            self.assertEqual(bridge["turn_event"](event), ("t", "turn", status))
            for bad in (None, [], {}, {"status": status}, {"id": "turn", "status": "unknown"}):
                with self.assertRaises(ValueError):
                    bridge["turn_event"]({**event, "params": {**params, "turn": bad}})


if __name__ == "__main__":
    unittest.main()
