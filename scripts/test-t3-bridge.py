"""Offline checks for fields consumed from the pinned Codex app-server protocol."""
from pathlib import Path
import json
import os
import runpy
import tempfile
import time
from unittest.mock import patch
import unittest

bridge = runpy.run_path(str(Path(__file__).with_name("t3-codex.py")))


class BridgeTests(unittest.TestCase):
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
