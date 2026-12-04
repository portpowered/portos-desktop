"""L3: the Roku plugin against a fake Roku device (test plan, M7).

Runs ``plugins/roku/worker.py`` as a real subprocess with the SDK vendored
beside it, drives it over stdio the way the host does, and checks what
reached the fake device over ECP (HTTP). Standard library only:

    python -m unittest discover -s tests/python -p "test_roku.py"
"""

import importlib.util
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
PLUGIN = REPO / "plugins" / "roku"
SDK = REPO / "sdk" / "python" / "portos_sdk"
sys.path.insert(0, str(REPO / "tests" / "fixtures" / "roku-device"))
sys.path.insert(0, str(PLUGIN))
# Importing from the plugin directory must not leave bytecode in it: the
# directory is what gets installed and signed.
sys.dont_write_bytecode = True

import roku_discovery  # noqa: E402
from fake_roku import FakeRoku, FakeSsdp  # noqa: E402

PREFIX = "port1/systems/zero/capability-interfaces/"


class Worker:
    """The Roku worker process, driven the way the host drives it."""

    def __init__(self, test):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)
        plugin = self.dir / "plugin"
        shutil.copytree(PLUGIN, plugin, ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copytree(SDK, plugin / "portos_sdk", ignore=shutil.ignore_patterns("__pycache__"))
        self.data = self.dir / "data"
        self.data.mkdir()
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
        return frame

    def call(self, method, params=None):
        self.next_id += 1
        self.send({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})
        deadline = time.monotonic() + 20
        while True:
            frame = self._next(deadline)
            if frame.get("id") == self.next_id and "method" not in frame:
                return frame
            self.notifications.append(frame)

    def notification(self, method, deadline_s=10, where=lambda frame: True):
        deadline = time.monotonic() + deadline_s
        while True:
            for i, frame in enumerate(self.notifications):
                if frame.get("method") == method and where(frame):
                    return self.notifications.pop(i)
            self.notifications.append(self._next(deadline))

    def start(self, config):
        init = self.call("initialize", {"supportedProtocolVersions": [1], "hostVersion": "test", "generationId": "g1"})
        assert init["result"]["protocolVersion"] == 1, init
        params = {"instanceId": "roku", "configRevision": "sha256:x", "dataDirectory": str(self.data), "config": config}
        return self.call("instance/start", params)

    def routes(self):
        return {r["nativeId"]: r for r in self.call("routes/enumerate", {"instanceId": "roku"})["result"]["routes"]}

    def attributes(self, native):
        return self.call("attributes/query", {"instanceId": "roku", "nativeId": native})

    def dispatch(self, native, ref, body=None):
        interface, name = ref.split("/")
        msg = {"header": {"namespace": PREFIX + interface, "name": name, "version": "1.0"}, "body": body or {}}
        params = {"instanceId": "roku", "localRouteId": native, "dispatchId": "d1", "timeoutMs": 5000, "message": msg}
        return self.call("message/dispatch", params)


def names(route):
    return sorted(i["name"][len(PREFIX) :] for i in route["interfaces"])


class RokuTests(unittest.TestCase):
    def device(self, **kwargs):
        device = FakeRoku(**kwargs).start()
        self.addCleanup(device.stop)
        return device

    def started(self, *devices, **config):
        w = Worker(self)
        settings = {"hosts": [d.host for d in devices], "poll_interval_ms": 0, "request_timeout_ms": 3000}
        settings.update(config)
        result = w.start(settings)
        self.assertEqual(result.get("result"), {}, result)
        routes = w.routes()
        self.assertEqual(len(routes), len(devices))
        return w, list(routes)

    def ok(self, reply):
        self.assertEqual(reply.get("result"), {"outcome": "completed"}, reply)

    def error(self, reply):
        self.assertIn("error", reply, reply)
        error = reply["error"]
        if error["code"] == -32602:  # Standard JSON-RPC: no typed data.
            return "INVALID_PARAMS", None
        return error["data"]["type"], error["data"].get("reason")

    def changed(self, w, native, name):
        """The next attributes/changed for ``native`` that carries ``name``."""
        frame = w.notification("attributes/changed", where=lambda f: f["params"]["nativeId"] == native and name in f["params"]["attributes"])
        return frame["params"]["attributes"][name]

    def test_a_roku_tv_and_a_stick_are_a_television_and_a_streaming_device(self):
        tv = self.device(active="12", media="play")
        stick = self.device(serial="YJ00AB123456", name="Bedroom", model="Roku Streaming Stick 4K", vendor="Roku", is_tv=False)
        w, natives = self.started(tv, stick)
        self.assertEqual(natives, ["x00400abcdef", "yj00ab123456"], "the serial number, route-safe")
        routes = w.routes()
        tv_route, stick_route = routes["x00400abcdef"], routes["yj00ab123456"]
        self.assertEqual(
            {k: tv_route[k] for k in ("displayName", "availability", "ontologicalTypes", "manufacturer", "model")},
            {"displayName": "Living Room TV", "availability": "ready", "ontologicalTypes": ["TELEVISION"], "manufacturer": "TCL", "model": "TCL Roku TV"},
        )
        self.assertEqual(tv_route["macAddresses"], ["00:0d:4b:00:00:01", "00:0d:4b:00:00:02"], "Wi-Fi, then Ethernet, from device-info")
        self.assertEqual(names(tv_route), ["application-launcher", "media-player", "power", "speaker"])
        self.assertEqual(
            tv_route["attributes"],
            {
                "playback-state": {"value": "PLAYING"},
                "now-playing": {"active": True, "appId": "12", "name": "Netflix", "positionMs": 12500},
                "application-list": {
                    "applications": [
                        {"catalogVendorId": 0, "applicationId": "12"},
                        {"catalogVendorId": 0, "applicationId": "837"},
                        {"catalogVendorId": 0, "applicationId": "tvinput.hdmi1"},
                    ]
                },
                "current-application": {"catalogVendorId": 0, "applicationId": "12"},
                "power": {"value": "ON"},
            },
        )
        self.assertEqual((stick_route["displayName"], stick_route["ontologicalTypes"]), ("Bedroom", ["STREAMING_DEVICE"]))
        self.assertEqual(names(stick_route), ["application-launcher", "media-player"])
        self.assertEqual(stick_route["attributes"]["current-application"], {}, "the home screen")
        self.assertEqual(stick_route["attributes"]["now-playing"], {"active": False})
        self.assertNotIn("power", stick_route["attributes"])
        # A stick has no volume or power of its own.
        self.assertEqual(self.error(w.dispatch("yj00ab123456", "speaker/adjust-volume", {"volumeDelta": 5}))[0], "UNSUPPORTED")
        self.assertEqual(self.error(w.dispatch("yj00ab123456", "power/turn-off"))[0], "UNSUPPORTED")
        self.assertEqual((tv.posts, stick.posts), ([], []), "reading changes nothing")

    def test_a_roku_soundbar_is_a_speaker_without_power(self):
        bar = self.device(serial="YK0001", name="Soundbar", model="Roku Streambar", vendor="Roku", is_tv=False)
        w, [native] = self.started(bar)
        route = w.routes()[native]
        self.assertEqual(route["ontologicalTypes"], ["SPEAKER"])
        self.assertEqual(names(route), ["application-launcher", "media-player", "speaker"])

    def test_launch_and_stop_reach_the_device(self):
        tv = self.device()
        w, [native] = self.started(tv)
        self.ok(w.dispatch(native, "application-launcher/launch-application", {"catalogVendorId": 0, "applicationId": "837"}))
        self.assertEqual(tv.posts, ["/launch/837"])
        self.assertEqual(self.changed(w, native, "current-application"), {"catalogVendorId": 0, "applicationId": "837"})
        self.ok(w.dispatch(native, "application-launcher/launch-application", {"catalogVendorId": 0, "applicationId": "12", "data": "contentId=a b&mediaType=movie"}))
        self.assertEqual(tv.posts[-1], "/launch/12?contentId=a+b&mediaType=movie")
        # Stopping an app that is not in front sends nothing; the one in front is left with Home.
        self.ok(w.dispatch(native, "application-launcher/stop-application", {"catalogVendorId": 0, "applicationId": "837"}))
        self.assertEqual(len(tv.posts), 2)
        self.ok(w.dispatch(native, "application-launcher/stop-application", {"catalogVendorId": 0, "applicationId": "12"}))
        self.assertEqual(tv.keys(), ["Home"])
        self.assertIsNone(tv.active)

    def test_bad_or_unknown_apps_send_nothing(self):
        tv = self.device()
        w, [native] = self.started(tv)
        launch = "application-launcher/launch-application"
        for bad in (
            {"applicationId": "12"},
            {"catalogVendorId": 5, "applicationId": "12"},
            {"catalogVendorId": "0", "applicationId": "12"},
            {"catalogVendorId": True, "applicationId": "12"},
            {"catalogVendorId": 0},
            {"catalogVendorId": 0, "applicationId": "../keypress/Home"},
            {"catalogVendorId": 0, "applicationId": "12?x=1"},
            {"catalogVendorId": 0, "applicationId": "12", "data": "not-a-query"},
            {"catalogVendorId": 0, "applicationId": "12", "data": 7},
        ):
            self.assertEqual(self.error(w.dispatch(native, launch, bad))[0], "INVALID_PARAMS", bad)
        self.assertEqual(self.error(w.dispatch(native, launch, {"catalogVendorId": 0, "applicationId": "999"}))[0], "NOT_FOUND")
        self.assertEqual(self.error(w.dispatch(native, "application-launcher/stop-application", {"catalogVendorId": 0, "applicationId": "a/b"}))[0], "INVALID_PARAMS")
        self.assertEqual(tv.posts, [])

    def test_play_and_pause_press_play_only_to_change_state(self):
        tv = self.device(active="12", media="play")
        w, [native] = self.started(tv)
        self.ok(w.dispatch(native, "media-player/play"))
        self.assertEqual(tv.posts, [], "already playing")
        self.ok(w.dispatch(native, "media-player/pause"))
        self.assertEqual(tv.keys(), ["Play"])
        self.assertEqual(tv.media, "pause")
        self.assertEqual(self.changed(w, native, "playback-state"), {"value": "PAUSED"})
        self.ok(w.dispatch(native, "media-player/pause"))
        self.assertEqual(tv.keys(), ["Play"], "already paused")
        self.ok(w.dispatch(native, "media-player/play"))
        self.assertEqual((tv.keys(), tv.media), (["Play", "Play"], "play"))
        self.ok(w.dispatch(native, "media-player/rewind"))
        self.ok(w.dispatch(native, "media-player/fast-forward"))
        self.assertEqual(tv.keys(), ["Play", "Play", "Rev", "Fwd"])
        self.assertEqual(self.error(w.dispatch(native, "media-player/stop"))[0], "UNSUPPORTED")
        self.assertEqual(len(tv.posts), 4)

    def test_play_and_pause_with_nothing_playing_send_nothing(self):
        tv = self.device(active="12", media="close")
        w, [native] = self.started(tv)
        for ref in ("media-player/play", "media-player/pause", "media-player/rewind", "media-player/fast-forward"):
            self.assertEqual(self.error(w.dispatch(native, ref)), ("CONFLICT", "NO_MEDIA_SESSION"), ref)
        self.assertEqual(tv.posts, [])

    def test_adjust_volume_presses_the_volume_keys(self):
        tv = self.device(volume=10)
        w, [native] = self.started(tv)
        self.ok(w.dispatch(native, "speaker/adjust-volume", {"volumeDelta": 3}))
        self.assertEqual((tv.keys(), tv.volume), (["VolumeUp"] * 3, 13))
        self.ok(w.dispatch(native, "speaker/adjust-volume", {"volumeDelta": -2}))
        self.assertEqual((tv.keys()[3:], tv.volume), (["VolumeDown"] * 2, 11))
        self.ok(w.dispatch(native, "speaker/adjust-volume", {"volumeDelta": 0}))
        self.ok(w.dispatch(native, "speaker/adjust-volume", {"volumeDelta": 0.4}))
        self.assertEqual(len(tv.posts), 6, "a fraction of a step is one press, nothing is none")
        self.ok(w.dispatch(native, "speaker/adjust-volume", {"volumeDelta": 60}))
        self.assertEqual(len(tv.keys()), 26, "at most 20 presses")
        for bad in ({"volumeDelta": "5"}, {"volumeDelta": 101}, {"volumeDelta": True}, {}):
            self.assertEqual(self.error(w.dispatch(native, "speaker/adjust-volume", bad))[0], "INVALID_PARAMS", bad)
        self.assertEqual(self.error(w.dispatch(native, "speaker/set-volume", {"volume": 20}))[0], "UNSUPPORTED")
        self.assertEqual(self.error(w.dispatch(native, "speaker/set-mute", {"mute": True}))[0], "UNSUPPORTED")
        self.assertEqual(len(tv.posts), 26)

    def test_a_press_lost_part_way_is_outcome_unknown(self):
        tv = self.device(volume=10)
        w, [native] = self.started(tv)
        tv.drop_after = 2
        reply = w.dispatch(native, "speaker/adjust-volume", {"volumeDelta": 5})
        self.assertEqual(self.error(reply)[0], "OUTCOME_UNKNOWN")
        self.assertIn("after 2 of 5", reply["error"]["message"])
        self.assertEqual(tv.keys(), ["VolumeUp"] * 3, "no press after the lost one")

    def test_power_on_a_roku_tv(self):
        tv = self.device(power_mode="DisplayOff")
        w, [native] = self.started(tv)
        self.assertEqual(w.routes()[native]["attributes"]["power"], {"value": "OFF"})
        self.ok(w.dispatch(native, "power/turn-on"))
        self.assertEqual((tv.keys(), tv.power_mode), (["PowerOn"], "PowerOn"))
        self.assertEqual(self.changed(w, native, "power"), {"value": "ON"})
        self.ok(w.dispatch(native, "power/turn-off"))
        self.assertEqual(tv.keys(), ["PowerOn", "PowerOff"])
        self.assertEqual(w.attributes(native)["result"]["attributes"]["power"], {"value": "OFF"})
        tv.power_mode = "Ready"
        self.assertEqual(w.attributes(native)["result"]["attributes"]["power"], {"value": "OFF"}, "standby is off")

    def test_limited_control_by_mobile_apps_is_denied(self):
        tv = self.device(active="12", media="play")
        w, [native] = self.started(tv)
        tv.limited = True
        for ref, body in (
            ("media-player/pause", None),
            ("application-launcher/launch-application", {"catalogVendorId": 0, "applicationId": "837"}),
            ("speaker/adjust-volume", {"volumeDelta": 2}),
        ):
            reply = w.dispatch(native, ref, body)
            self.assertEqual(self.error(reply), ("DENIED", "ECP_LIMITED"), ref)
            self.assertIn("Network access to Permissive", reply["error"]["message"])
        self.assertEqual(tv.posts, [])
        health = w.call("instance/health", {"instanceId": "roku"})["result"]
        self.assertEqual(health["status"], "degraded")
        self.assertIn("Control by mobile apps", health["detail"])
        tv.limited = False
        self.ok(w.dispatch(native, "speaker/adjust-volume", {"volumeDelta": 1}))
        self.assertEqual(w.call("instance/health", {"instanceId": "roku"})["result"], {"status": "ok"})

    def test_a_lost_answer_to_a_command_is_outcome_unknown(self):
        tv = self.device()
        w, [native] = self.started(tv)
        tv.drop_after = 0
        self.assertEqual(self.error(w.dispatch(native, "application-launcher/launch-application", {"catalogVendorId": 0, "applicationId": "12"}))[0], "OUTCOME_UNKNOWN")
        self.assertEqual(tv.posts, ["/launch/12"], "the device acted on it")

    def test_an_unreachable_device_is_unavailable(self):
        tv = self.device(active="12", media="play")
        w, [native] = self.started(tv)
        tv.stop()
        self.assertEqual(self.error(w.dispatch(native, "speaker/adjust-volume", {"volumeDelta": 1})), ("UNAVAILABLE", "DEVICE_UNREACHABLE"))
        self.assertEqual(self.error(w.dispatch(native, "media-player/pause")), ("UNAVAILABLE", "DEVICE_UNREACHABLE"))
        self.assertEqual(self.error(w.attributes(native)), ("UNAVAILABLE", "DEVICE_UNREACHABLE"))
        route = w.routes()[native]
        self.assertEqual((route["availability"], route["displayName"]), ("unavailable", "Living Room TV"), "still known by its name")
        self.assertEqual(self.error(w.dispatch("no-such-device", "media-player/play"))[0], "NOT_FOUND")

    def test_changes_made_elsewhere_are_published(self):
        tv = self.device()
        w, [native] = self.started(tv, poll_interval_ms=100)
        with tv.lock:
            tv.active, tv.media = "837", "play"
        self.assertEqual(self.changed(w, native, "current-application"), {"catalogVendorId": 0, "applicationId": "837"})
        with tv.lock:
            tv.name = "Den TV"
        frame = w.notification("routes/changed")
        self.assertGreater(frame["params"]["revision"], 1)
        self.assertEqual(w.routes()[native]["displayName"], "Den TV")

    def test_bad_hosts_are_invalid_config(self):
        for hosts in ("192.168.1.40", ["http://192.168.1.40/"], ["192.168.1.40/query"]):
            w = Worker(self)
            reply = w.start({"hosts": hosts})
            self.assertEqual(reply["error"]["data"]["type"], "INVALID_CONFIG", reply)


class DiscoveryTests(unittest.TestCase):
    def test_devices_answering_ssdp_are_found_once_each(self):
        responder = FakeSsdp([("YJ00AB123456", 8060), ("X00400ABCDEF", 50123)]).start()
        self.addCleanup(responder.stop)
        found = roku_discovery.discover(timeout=1.0, address=responder.address)
        self.assertEqual(
            found,
            [{"address": "127.0.0.1", "port": 8060, "id": "YJ00AB123456"}, {"address": "127.0.0.1", "port": 50123, "id": "X00400ABCDEF"}],
            "junk, another search target, a reply naming another host and duplicates are dropped",
        )

    def test_a_lost_search_is_sent_again(self):
        responder = FakeSsdp([("YJ00AB123456", 8060)], ignore=1).start()
        self.addCleanup(responder.stop)
        found = roku_discovery.discover(timeout=1.8, address=responder.address)
        self.assertEqual([d["id"] for d in found], ["YJ00AB123456"])
        self.assertGreaterEqual(responder.queries, 2)

    def test_nothing_answering_is_an_empty_list(self):
        responder = FakeSsdp([]).start()
        self.addCleanup(responder.stop)
        self.assertEqual(roku_discovery.discover(timeout=0.5, address=responder.address), [])

    def test_replies_are_parsed_strictly(self):
        def reply(location, st="roku:ecp", status="HTTP/1.1 200 OK", usn="uuid:roku:ecp:P0A070000007"):
            return f"{status}\r\nST: {st}\r\nUSN: {usn}\r\nLOCATION: {location}\r\n\r\n".encode()

        parse = roku_discovery.parse_reply
        self.assertEqual(parse(reply("http://192.168.1.134:8060/"), "192.168.1.134"), {"address": "192.168.1.134", "port": 8060, "id": "P0A070000007"})
        self.assertEqual(parse(reply("http://192.168.1.134/", usn="uuid:other"), "192.168.1.134"), {"address": "192.168.1.134", "port": 8060, "id": ""})
        for bad, sender in (
            (reply("http://192.168.1.134:8060/"), "192.168.1.200"),
            (reply("https://192.168.1.134:8060/"), "192.168.1.134"),
            (reply("http://roku.local:8060/"), "192.168.1.134"),
            (reply("http://192.168.1.134:99999/"), "192.168.1.134"),
            (reply("http://192.168.1.134:8060/", st="upnp:rootdevice"), "192.168.1.134"),
            (reply("http://192.168.1.134:8060/", status="NOTIFY * HTTP/1.1"), "192.168.1.134"),
            (b"\xff\xfe", "192.168.1.134"),
        ):
            self.assertIsNone(parse(bad, sender), bad)

    def test_the_kind_of_device_comes_from_its_device_info(self):
        sys.path.insert(0, str(SDK.parent))
        # Loaded by path: another plugin's tests may have imported a `worker` already.
        spec = importlib.util.spec_from_file_location("roku_worker", PLUGIN / "worker.py")
        worker = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(worker)

        def kind(model, is_tv=False):
            return worker.ontological_types(worker.Device("n", "h", 8060, {"model-name": model, "is-tv": "true" if is_tv else "false"}))

        self.assertEqual(kind("TCL Roku TV", is_tv=True), ["TELEVISION"])
        self.assertEqual(kind("Roku Ultra"), ["STREAMING_DEVICE"])
        self.assertEqual(kind("Roku Smart Soundbar"), ["SPEAKER"])
        self.assertEqual(kind("Roku Streambar"), ["SPEAKER"])
        self.assertEqual(kind(""), ["STREAMING_DEVICE"])
        self.assertEqual(worker.route_safe("X00400ABCDEF"), "x00400abcdef")
        self.assertEqual(worker.playback({"state": "buffer"}), "LOADING")
        self.assertEqual(worker.playback({"state": "stop"}), "STOPPED")
        self.assertEqual(worker.playback(None), "STOPPED")


if __name__ == "__main__":
    unittest.main()
