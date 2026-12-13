"""Offline checks for fields consumed from the pinned Codex app-server protocol."""
from pathlib import Path
import runpy
import unittest

bridge = runpy.run_path(str(Path(__file__).with_name("t3-codex.py")))


class BridgeTests(unittest.TestCase):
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
        for bad in (None, [], "unexpected", {"type": "workspaceWrite"}):
            with self.assertRaises(ValueError):
                bridge["thread_result"]({"result": {**result, "sandbox": bad}})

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
