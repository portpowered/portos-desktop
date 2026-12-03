"""L3: the Philips Hue plugin against a fake bridge (test plan, M7).

Runs ``plugins/philips-hue/worker.py`` as a real subprocess with the SDK
vendored beside it, drives it over stdio the way the host does (answering
its ``secret/get`` requests), and checks what reached the fake bridge.
Standard library only:

    python -m unittest discover -s tests/python
"""

import json
import os
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PLUGIN = REPO / "plugins" / "philips-hue"
SDK = REPO / "sdk" / "python" / "portos_sdk"
sys.path.insert(0, str(REPO / "tests" / "fixtures" / "hue-bridge"))
sys.path.insert(0, str(PLUGIN))
# Importing from the plugin directory must not leave bytecode in it: the
# directory is what gets installed and signed.
sys.dont_write_bytecode = True

import hue_discovery  # noqa: E402
from fake_bridge import DEFAULT_KEY, FakeBridge  # noqa: E402
from fake_mdns import FakeResponder, reply  # noqa: E402

PREFIX = "port1/systems/zero/capability-interfaces/"
LIVING, HALLWAY, DESK = "00-17-88-01-00-aa-bb-01-0b", "00-17-88-01-00-aa-bb-02-0b", "00-17-88-01-00-aa-bb-05-0b"


class Worker:
    """The Hue worker process, with a host stand-in that serves its secret."""

    def __init__(self, test, secret=DEFAULT_KEY):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)
        plugin = self.dir / "plugin"
        shutil.copytree(PLUGIN, plugin, ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copytree(SDK, plugin / "portos_sdk", ignore=shutil.ignore_patterns("__pycache__"))
        self.data = self.dir / "data"
        self.data.mkdir()
        self.secret = secret
        env = {k: v for k, v in os.environ.items() if not k.startswith("PYTHON")}
        self.proc = subprocess.Popen(
            [sys.executable, "-E", "-s", "-B", str(plugin / "worker.py")],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=self.data,
            env=env,
        )
        test.addCleanup(self.close)
        self.frames: "queue.Queue[dict]" = queue.Queue()
        self.notifications = []
        self.next_id = 0
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        for line in self.proc.stdout:
            self.frames.put(json.loads(line))
        self.frames.put({"closed": True})

    def close(self):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(10)
        self.reader.join(10)
        for stream in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
            stream.close()

    def send(self, frame):
        self.proc.stdin.write(json.dumps(frame).encode() + b"\n")
        self.proc.stdin.flush()

    def _next(self, deadline):
        try:
            frame = self.frames.get(timeout=max(0.0, deadline - time.monotonic()))
        except queue.Empty:
            raise AssertionError("timed out waiting for the worker") from None
        if frame.get("closed"):
            raise AssertionError("worker closed stdout: " + self.proc.stderr.read().decode())
        if "method" in frame and "id" in frame:
            self._answer(frame)
            return None
        return frame

    def _answer(self, request):
        if request["method"] == "secret/get" and request["params"]["name"] == "application-key" and self.secret is not None:
            self.send({"jsonrpc": "2.0", "id": request["id"], "result": {"value": self.secret}})
        else:
            error = {"code": -32007, "message": "secret is not set", "data": {"type": "NOT_FOUND"}}
            self.send({"jsonrpc": "2.0", "id": request["id"], "error": error})

    def call(self, method, params=None):
        self.next_id += 1
        self.send({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})
        deadline = time.monotonic() + 15
        while True:
            frame = self._next(deadline)
            if frame is None:
                continue
            if frame.get("id") == self.next_id:
                return frame
            self.notifications.append(frame)

    def notification(self, method, deadline_s=10):
        """The next notification for ``method``, waiting up to the deadline."""
        deadline = time.monotonic() + deadline_s
        while True:
            for i, frame in enumerate(self.notifications):
                if frame.get("method") == method:
                    return self.notifications.pop(i)
            frame = self._next(deadline)
            if frame is not None:
                self.notifications.append(frame)

    def start(self, config):
        init = self.call("initialize", {"supportedProtocolVersions": [1], "hostVersion": "test", "generationId": "g1"})
        assert init["result"]["protocolVersion"] == 1, init
        params = {"instanceId": "hue", "configRevision": "sha256:x", "dataDirectory": str(self.data), "config": config}
        return self.call("instance/start", params)

    def dispatch(self, native, ref, body=None):
        interface, name = ref.split("/")
        msg = {"header": {"namespace": PREFIX + interface, "name": name, "version": "1.0"}, "body": body or {}}
        params = {"instanceId": "hue", "localRouteId": native, "dispatchId": "d1", "timeoutMs": 5000, "message": msg}
        return self.call("message/dispatch", params)


class HueTests(unittest.TestCase):
    def setUp(self):
        self.bridge = FakeBridge().start()
        self.addCleanup(self.bridge.stop)

    def started(self, **config):
        w = Worker(self)
        result = w.start({"bridge_host": self.bridge.host, "poll_interval_ms": 0, **config})
        self.assertEqual(result.get("result"), {}, result)
        return w

    def ok(self, reply):
        self.assertEqual(reply.get("result"), {"outcome": "completed"}, reply)

    def error_type(self, reply):
        self.assertIn("error", reply, reply)
        return reply["error"]["data"]["type"]

    def test_lights_become_routes_with_canonical_interfaces_and_attributes(self):
        w = self.started()
        routes = {r["nativeId"]: r for r in w.call("routes/enumerate", {"instanceId": "hue"})["result"]["routes"]}
        self.assertEqual(list(routes), [LIVING, HALLWAY, DESK])
        names = lambda r: [i["name"][len(PREFIX) :] for i in r["interfaces"]]  # noqa: E731
        self.assertEqual(names(routes[LIVING]), ["power", "brightness", "color", "color-temperature"])
        self.assertEqual(names(routes[HALLWAY]), ["power", "brightness"])
        self.assertEqual(names(routes[DESK]), ["power", "brightness", "color-temperature"])
        self.assertEqual(routes[LIVING]["displayName"], "Living room")
        self.assertEqual(
            routes[LIVING]["attributes"],
            {
                "power": {"value": "ON"},
                "brightness": {"value": 100},
                "color": {"color": {"hue": 46.2, "saturation": 55.1, "brightness": 100}},
                "color-temperature-in-kelvin": {"value": 2732},
                "relative-color-temperature": {"value": 39},
            },
        )
        self.assertEqual(routes[HALLWAY]["attributes"], {"power": {"value": "OFF"}, "brightness": {"value": 50}})
        self.assertEqual([r["availability"] for r in routes.values()], ["ready", "ready", "unavailable"])

    def test_power_commands_reach_the_bridge_and_report_attributes(self):
        w = self.started()
        self.ok(w.dispatch(LIVING, "power/turn-off"))
        self.assertFalse(self.bridge.state("1")["on"])
        changed = w.notification("attributes/changed")["params"]
        self.assertEqual((changed["nativeId"], changed["attributes"]["power"]), (LIVING, {"value": "OFF"}))
        self.ok(w.dispatch(LIVING, "power/turn-on"))
        self.assertTrue(self.bridge.state("1")["on"])
        attrs = w.call("attributes/query", {"instanceId": "hue", "nativeId": LIVING})["result"]["attributes"]
        self.assertEqual(attrs["power"], {"value": "ON"})

    def test_brightness(self):
        w = self.started()
        self.ok(w.dispatch(HALLWAY, "brightness/set-brightness", {"brightness": 50}))
        self.assertEqual((self.bridge.state("2")["on"], self.bridge.state("2")["bri"]), (True, 127))
        self.ok(w.dispatch(HALLWAY, "brightness/adjust-brightness", {"brightnessDelta": -30}))
        self.assertEqual(self.bridge.state("2")["bri"], 51)
        self.ok(w.dispatch(HALLWAY, "brightness/set-brightness", {"brightness": 0}))
        self.assertFalse(self.bridge.state("2")["on"])
        # Brightening an off light starts from zero.
        self.ok(w.dispatch(HALLWAY, "brightness/adjust-brightness", {"brightnessDelta": 20}))
        self.assertEqual((self.bridge.state("2")["on"], self.bridge.state("2")["bri"]), (True, 51))

    def test_color_and_color_temperature(self):
        w = self.started()
        self.ok(w.dispatch(LIVING, "color/set-color", {"color": {"hue": 240, "saturation": 100, "brightness": 50}}))
        s = self.bridge.state("1")
        self.assertEqual((s["hue"], s["sat"], s["bri"], s["colormode"]), (43690, 254, 127, "hs"))
        self.ok(w.dispatch(LIVING, "color-temperature/set-color-temperature", {"colorTemperatureInKelvin": 2700}))
        self.assertEqual((self.bridge.state("1")["ct"], self.bridge.state("1")["colormode"]), (370, "ct"))
        # Out-of-range requests clamp to what the light can do.
        self.ok(w.dispatch(LIVING, "color-temperature/set-color-temperature", {"colorTemperatureInKelvin": 10000}))
        self.assertEqual(self.bridge.state("1")["ct"], 153)
        self.ok(w.dispatch(LIVING, "color-temperature/set-relative-color-temperature", {"percent": 0}))
        self.assertEqual(self.bridge.state("1")["ct"], 500)
        self.ok(w.dispatch(LIVING, "color-temperature/increase-color-temperature"))
        self.assertEqual(self.bridge.state("1")["ct"], 465)
        self.ok(w.dispatch(LIVING, "color-temperature/decrease-color-temperature"))
        self.assertEqual(self.bridge.state("1")["ct"], 500)

    def test_bad_requests_are_typed_and_never_sent(self):
        w = self.started()
        before = len(self.bridge.requests)
        self.assertEqual(self.error_type(w.dispatch(HALLWAY, "color/set-color", {"color": {"hue": 1, "saturation": 1, "brightness": 1}})), "UNSUPPORTED")
        self.assertEqual(w.dispatch(HALLWAY, "brightness/set-brightness", {"brightness": 101})["error"]["code"], -32602)
        self.assertEqual(w.dispatch(HALLWAY, "brightness/set-brightness", {})["error"]["code"], -32602)
        self.assertEqual(self.error_type(w.dispatch(HALLWAY, "power/blink")), "UNSUPPORTED")
        self.assertEqual(self.bridge.requests[before:], [])
        self.assertEqual(self.error_type(w.dispatch("no-such-light", "power/turn-off")), "NOT_FOUND")

    def test_a_light_removed_from_the_bridge_is_not_found(self):
        w = self.started()
        with self.bridge.lock:
            del self.bridge.lights["2"]
        self.assertEqual(self.error_type(w.dispatch(HALLWAY, "power/turn-on")), "NOT_FOUND")

    def test_a_bridge_that_hangs_up_after_a_command_is_outcome_unknown(self):
        w = self.started()
        self.bridge.drop_puts = True
        reply = w.dispatch(LIVING, "power/turn-off")
        self.assertEqual(self.error_type(reply), "OUTCOME_UNKNOWN")
        self.assertFalse(self.bridge.state("1")["on"], "the fake applied the change before hanging up")

    def test_an_unreachable_bridge_is_unavailable_and_nothing_was_sent(self):
        w = self.started()
        self.bridge.stop()
        reply = w.dispatch(LIVING, "power/turn-off")
        self.assertEqual(self.error_type(reply), "UNAVAILABLE")
        self.assertEqual(reply["error"]["data"]["reason"], "BRIDGE_UNREACHABLE")

    def test_health_is_degraded_while_the_bridge_cannot_be_polled(self):
        w = self.started(poll_interval_ms=50)
        self.assertEqual(w.call("instance/health", {"instanceId": "hue"})["result"], {"status": "ok"})
        self.bridge.stop()
        deadline = time.monotonic() + 10
        while True:
            health = w.call("instance/health", {"instanceId": "hue"})["result"]
            if health["status"] == "degraded" or time.monotonic() > deadline:
                break
            time.sleep(0.02)
        self.assertEqual(health["status"], "degraded", health)
        self.assertIn("bridge", health["detail"].lower())

    def test_start_failures_are_typed(self):
        missing = Worker(self, secret=None).start({"bridge_host": self.bridge.host})
        self.assertEqual(self.error_type(missing), "INVALID_CONFIG")
        self.assertIn("portos secrets set hue application-key", missing["error"]["message"])

        wrong = Worker(self, secret="wrong-key").start({"bridge_host": self.bridge.host})
        self.assertEqual((self.error_type(wrong), wrong["error"]["data"]["reason"]), ("DENIED", "UNAUTHORIZED"))

        port = self.bridge.host.rsplit(":", 1)[1]
        self.bridge.stop()
        gone = Worker(self).start({"bridge_host": f"127.0.0.1:{port}"})
        self.assertEqual(self.error_type(gone), "UNAVAILABLE")

        self.assertEqual(self.error_type(Worker(self).start({})), "INVALID_CONFIG")

    def test_polling_reports_changes_made_elsewhere(self):
        w = self.started(poll_interval_ms=50)
        with self.bridge.lock:
            self.bridge.lights["2"]["state"]["on"] = True
        changed = w.notification("attributes/changed")["params"]
        self.assertEqual((changed["nativeId"], changed["attributes"]["power"]), (HALLWAY, {"value": "ON"}))
        with self.bridge.lock:
            self.bridge.lights["9"] = {"name": "Porch", "uniqueid": "00:17:88:01:00:aa:bb:09-0b", "state": {"on": False, "reachable": True}}
        revision = w.notification("routes/changed")["params"]["revision"]
        self.assertGreater(revision, 1)
        routes = w.call("routes/enumerate", {"instanceId": "hue"})["result"]
        self.assertEqual(routes["revision"], revision)
        self.assertIn("Porch", [r["displayName"] for r in routes["routes"]])

    def test_pairing(self):
        pair = [sys.executable, "-E", "-s", "-B", str(PLUGIN / "pair.py"), self.bridge.host, "--interval", "0.05"]
        late = subprocess.run(pair + ["--wait", "0"], capture_output=True, timeout=30)
        self.assertEqual(late.returncode, 3, late.stderr)
        self.assertEqual(late.stdout, b"")
        self.bridge.link_pressed = True
        paired = subprocess.run(pair, capture_output=True, timeout=30)
        self.assertEqual(paired.returncode, 0, paired.stderr)
        self.assertEqual(paired.stdout.decode().strip(), DEFAULT_KEY)
        self.assertIn(f'bridge_host = "{self.bridge.host}"', paired.stderr.decode())


BRIDGE_A = ("Hue Bridge - 0A0B0C", "192.168.1.20", "001788fffe0a0b0c")
BRIDGE_B = ("Hue Bridge - 1D2E3F", "192.168.1.21", "001788fffe1d2e3f")


class DiscoveryTests(unittest.TestCase):
    def responder(self, *bridges):
        r = FakeResponder(list(bridges)).start()
        self.addCleanup(r.stop)
        return r

    def pair(self, *args):
        cmd = [sys.executable, "-E", "-s", "-B", str(PLUGIN / "pair.py"), "--discovery-timeout", "0.5", *args]
        return subprocess.run(cmd, capture_output=True, timeout=30)

    def test_the_query_asks_for_hue_bridges(self):
        query_id, _ = hue_discovery.parse_response(hue_discovery.build_query(77))
        self.assertEqual(query_id, 77)
        self.assertIn(b"\x04_hue\x04_tcp\x05local\x00\x00\x0c\x00\x01", hue_discovery.build_query(77))

    def test_compressed_replies_are_parsed(self):
        query_id, records = hue_discovery.parse_response(reply(9, [BRIDGE_A]))
        self.assertEqual(query_id, 9)
        self.assertEqual(
            hue_discovery.bridges_from(records),
            [{"address": "192.168.1.20", "id": "001788fffe0a0b0c", "name": "Hue Bridge - 0A0B0C"}],
        )

    def test_malformed_packets_are_rejected(self):
        packet = reply(9, [BRIDGE_A])
        for bad in (b"", packet[:11], packet[:40], packet[:12] + b"\xc0\x0c"):
            with self.assertRaises(ValueError, msg=bad):
                hue_discovery.parse_response(bad)

    def test_discover_merges_duplicates_and_ignores_junk(self):
        r = self.responder(BRIDGE_B, BRIDGE_A)
        found = hue_discovery.discover(0.5, r.address)
        self.assertEqual([b["address"] for b in found], ["192.168.1.20", "192.168.1.21"])
        self.assertEqual(len(r.queries), 1)

    def test_pair_lists_bridges(self):
        r = self.responder(BRIDGE_A, BRIDGE_B)
        listed = self.pair("--discover", "--mdns", "%s:%d" % r.address)
        self.assertEqual((listed.returncode, listed.stdout.decode().split()), (0, ["192.168.1.20", "192.168.1.21"]))

    def test_pair_needs_an_address_when_several_bridges_answer(self):
        r = self.responder(BRIDGE_A, BRIDGE_B)
        several = self.pair("--mdns", "%s:%d" % r.address)
        self.assertEqual(several.returncode, 2)
        self.assertEqual(several.stdout, b"")
        self.assertIn("192.168.1.21", several.stderr.decode())

    def test_pair_uses_the_only_bridge_that_answers(self):
        # Nothing serves the Hue API at this address, so pairing then fails
        # as unreachable; the point is that discovery chose it.
        r = self.responder(("Hue Bridge - 0A0B0C", "127.0.0.1", "001788fffe0a0b0c"))
        one = self.pair("--mdns", "%s:%d" % r.address, "--wait", "0")
        self.assertEqual(one.returncode, 1)
        self.assertEqual(one.stdout, b"")
        self.assertIn("found the bridge at 127.0.0.1  (Hue Bridge - 0A0B0C, id 001788fffe0a0b0c)", one.stderr.decode())

    def test_pair_without_any_bridge(self):
        r = self.responder()
        none = self.pair("--mdns", "%s:%d" % r.address)
        self.assertEqual(none.returncode, 1)
        self.assertIn("no Hue bridge answered", none.stderr.decode())


if __name__ == "__main__":
    unittest.main()
