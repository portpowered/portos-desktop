"""L3: the Python SDK speaks the plugin protocol (test plan, "Python SDK").

Runs the Python mock light fixture as a real subprocess and drives it over
stdio the way the Rust host does. Standard library only:

    python -m unittest discover -s sdk/python/tests
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SDK = REPO / "sdk" / "python" / "portos_sdk"
FIXTURE = REPO / "tests" / "fixtures" / "plugins" / "mock-light-python"
POWER = "port1/systems/zero/capability-interfaces/power"


class Worker:
    """A worker process with the SDK vendored beside it, as the host installs it."""

    def __init__(self, test, env=None):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)
        plugin = self.dir / "plugin"
        shutil.copytree(FIXTURE, plugin)
        shutil.copytree(SDK, plugin / "portos_sdk", ignore=shutil.ignore_patterns("__pycache__"))
        self.data = self.dir / "data"
        self.data.mkdir()
        full_env = {k: v for k, v in os.environ.items() if not k.startswith("PYTHON")}
        full_env.update(env or {})
        self.proc = subprocess.Popen(
            [sys.executable, "-E", "-s", "-B", str(plugin / "worker.py")],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=self.data,
            env=full_env,
        )
        test.addCleanup(self.close)
        self.next_id = 0
        self.notifications = []

    def close(self):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(10)
        for stream in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
            stream.close()

    def send_raw(self, data: bytes):
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def read(self):
        line = self.proc.stdout.readline()
        if not line:
            raise AssertionError("worker closed stdout: " + self.proc.stderr.read().decode())
        return json.loads(line)

    def call(self, method, params=None):
        self.next_id += 1
        self.send_raw(json.dumps({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}).encode() + b"\n")
        while True:
            frame = self.read()
            if frame.get("id") == self.next_id:
                return frame
            self.notifications.append(frame)

    def start(self, config=None):
        init = self.call("initialize", {"supportedProtocolVersions": [1], "hostVersion": "test", "generationId": "g1"})
        assert init["result"]["protocolVersion"] == 1, init
        started = self.call(
            "instance/start",
            {"instanceId": "lights", "configRevision": "sha256:x", "dataDirectory": str(self.data), "config": config or {}},
        )
        return started


def dispatch(name, route="living-room", instance="lights"):
    return {
        "instanceId": instance,
        "localRouteId": route,
        "dispatchId": "d1",
        "timeoutMs": 5000,
        "message": {"header": {"namespace": POWER, "name": name, "version": "1.0"}, "body": {}},
    }


class ProtocolTests(unittest.TestCase):
    def test_handshake_routes_dispatch_and_state(self):
        w = Worker(self)
        self.assertEqual(w.start()["result"], {})
        routes = w.call("routes/enumerate", {"instanceId": "lights"})["result"]
        self.assertEqual([r["nativeId"] for r in routes["routes"]], ["living-room", "kitchen"])
        self.assertEqual(routes["routes"][0]["interfaces"], [{"name": POWER, "version": "1.0"}])

        self.assertEqual(w.call("message/dispatch", dispatch("turn-off"))["result"], {"outcome": "completed"})
        self.assertEqual(
            w.notifications[-1],
            {
                "jsonrpc": "2.0",
                "method": "attributes/changed",
                "params": {"instanceId": "lights", "nativeId": "living-room", "revision": 2, "attributes": {"power": "off"}},
            },
        )
        attrs = w.call("attributes/query", {"instanceId": "lights", "nativeId": "living-room"})["result"]
        self.assertEqual(attrs, {"attributes": {"power": "off"}})
        self.assertEqual(json.loads((w.data / "state.json").read_text()), {"living-room": False, "kitchen": True})

        self.assertIsNone(w.call("shutdown")["result"])
        self.assertEqual(w.proc.wait(10), 0)

    def test_describe_validate_and_progress(self):
        w = Worker(self)
        init = w.call("initialize", {"supportedProtocolVersions": [1], "hostVersion": "test", "generationId": "g1"})
        self.assertEqual(init["result"]["protocolVersion"], 1, init)
        self.assertEqual(w.call("plugin/describe")["result"], {"pluginVersion": "0.1.0", "sdk": "python"})
        twins = {"lights": [{"id": "a", "name": "A"}, {"id": "a", "name": "B"}]}
        refused = w.call("config/validate", {"instanceId": "lights", "config": twins})
        self.assertEqual(refused["error"]["code"], -32008, refused)
        self.assertIn("two lights", refused["error"]["message"])
        self.assertEqual(w.call("config/validate", {"instanceId": "lights", "config": {}})["result"], {})
        started = w.call(
            "instance/start",
            {"instanceId": "lights", "configRevision": "sha256:x", "dataDirectory": str(w.data), "config": {"dispatch_delay_ms": 10}},
        )
        self.assertEqual(started["result"], {})
        w.notifications.clear()
        self.assertEqual(w.call("message/dispatch", dispatch("turn-off"))["result"], {"outcome": "completed"})
        progress = [n for n in w.notifications if n.get("method") == "request/progress"]
        self.assertEqual(
            progress,
            [
                {
                    "jsonrpc": "2.0",
                    "method": "request/progress",
                    "params": {"instanceId": "lights", "id": w.next_id, "dispatchId": "d1", "message": "waiting", "fraction": 0.0},
                }
            ],
        )

    def test_a_cancelled_request_is_answered_and_the_worker_goes_on(self):
        w = Worker(self)
        w.start({"dispatch_delay_ms": 60000})
        w.send_raw(json.dumps({"jsonrpc": "2.0", "id": "host:7", "method": "message/dispatch", "params": dispatch("turn-off")}).encode() + b"\n")
        w.send_raw(json.dumps({"jsonrpc": "2.0", "method": "request/cancel", "params": {"id": "host:7"}}).encode() + b"\n")
        frame = w.read()
        while "id" not in frame:  # request/progress before it waits
            frame = w.read()
        self.assertEqual(frame["id"], "host:7", frame)
        self.assertEqual(frame["error"]["code"], -32004, frame)
        # Unknown IDs and malformed cancels are ignored.
        w.send_raw(b'{"jsonrpc": "2.0", "method": "request/cancel", "params": {"id": "nope"}}\n')
        w.send_raw(b'{"jsonrpc": "2.0", "method": "request/cancel", "params": 3}\n')
        attrs = w.call("attributes/query", {"instanceId": "lights", "nativeId": "living-room"})
        self.assertIn("result", attrs)
        self.assertIsNone(w.call("shutdown")["result"])
        self.assertEqual(w.proc.wait(10), 0)

    def test_requests_before_initialize_and_incompatible_protocol(self):
        w = Worker(self)
        self.assertEqual(w.call("routes/enumerate", {"instanceId": "lights"})["error"]["data"]["type"], "UNAVAILABLE")
        err = w.call("initialize", {"supportedProtocolVersions": [99], "hostVersion": "t", "generationId": "g"})["error"]
        self.assertEqual((err["code"], err["data"]["type"]), (-32005, "INCOMPATIBLE_PROTOCOL"))

    def test_instance_binding(self):
        w = Worker(self)
        w.start()
        err = w.call("message/dispatch", dispatch("turn-off", instance="other"))["error"]
        self.assertEqual(err["data"]["type"], "DENIED")
        err = w.call("instance/start", {"instanceId": "other", "configRevision": "x", "dataDirectory": str(w.data), "config": {}})["error"]
        self.assertEqual(err["data"]["type"], "CONFLICT")

    def test_typed_errors(self):
        w = Worker(self)
        w.start()
        self.assertEqual(w.call("message/dispatch", dispatch("turn-off", route="garage"))["error"]["data"]["type"], "NOT_FOUND")
        self.assertEqual(w.call("message/dispatch", dispatch("blink"))["error"]["data"]["type"], "UNSUPPORTED")
        self.assertEqual(w.call("no/such-method", {})["error"]["code"], -32601)
        self.assertEqual(w.call("message/dispatch", {"instanceId": "lights"})["error"]["code"], -32602)

    def test_start_failure_is_typed(self):
        w = Worker(self)
        err = w.start({"fail_start": True})["error"]
        self.assertEqual(err["data"]["type"], "INVALID_CONFIG")

    def test_malformed_and_oversized_frames_are_answered_not_fatal(self):
        w = Worker(self)
        w.send_raw(b"{not json\n")
        self.assertEqual(w.read()["error"]["code"], -32700)
        w.send_raw(b'"x' + b"a" * (1024 * 1024 + 10) + b'"\n')
        self.assertEqual(w.read()["error"]["code"], -32600)
        self.assertIn("result", w.call("initialize", {"supportedProtocolVersions": [1], "hostVersion": "t", "generationId": "g"}))

    def test_closing_stdin_stops_the_worker(self):
        w = Worker(self)
        w.start()
        w.proc.stdin.close()
        self.assertEqual(w.proc.wait(10), 0)

    def test_required_python_version_is_enforced(self):
        w = Worker(self, env={"PORTOS_PYTHON_REQUIRES": "99.0"})
        self.assertEqual(w.proc.wait(10), 78)
        self.assertIn(b"needs Python 99.0 or newer", w.proc.stderr.read())


if __name__ == "__main__":
    unittest.main()
