"""L3: the AirPlay plugin against fake AirPlay receivers (test plan, M7).

Runs ``plugins/airplay/worker.py`` as a real subprocess with the SDK
vendored beside it, drives it over stdio the way the host does, and points
its mDNS queries at a fake responder on a loopback port. Standard library
only:

    python -m unittest discover -s tests/python -p "test_airplay.py"
"""

import importlib.util
import json
import os
import plistlib
import queue
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PLUGIN = REPO / "plugins" / "airplay"
SDK = REPO / "sdk" / "python" / "portos_sdk"
sys.path.insert(0, str(REPO / "tests" / "fixtures" / "airplay-device"))
sys.path.insert(0, str(PLUGIN))
# Importing from the plugin directory must not leave bytecode in it: the
# directory is what gets installed and signed.
sys.dont_write_bytecode = True

import airplay_discovery  # noqa: E402
from fake_airplay import FakeAirPlay, FakeResponder  # noqa: E402

PREFIX = "port1/systems/zero/capability-interfaces/"

# Starts the worker as the host does, except that its mDNS queries go to the
# fake responder's loopback port (argv[2]; 0 leaves them alone). The plugin
# itself has no test hook.
LAUNCHER = """\
import runpy, sys
plugin, port = sys.argv[1], int(sys.argv[2])
sys.path.insert(0, plugin)
import airplay_discovery
if port:
    airplay_discovery.MDNS_ADDRESS = ("127.0.0.1", port)
    airplay_discovery.MDNS_PORT = port
sys.argv = [plugin + "/worker.py"]
runpy.run_path(plugin + "/worker.py", run_name="__main__")
"""


def load_worker():
    """The worker module, loaded by path: another plugin's tests may have
    imported a `worker` already."""
    sys.path.insert(0, str(SDK.parent))
    spec = importlib.util.spec_from_file_location("airplay_worker", PLUGIN / "worker.py")
    worker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(worker)
    return worker


def closed_port():
    """A loopback port nothing listens on."""
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def apple_tv_info(**extra):
    info = {
        "name": "Den",
        "model": "AppleTV14,1",
        "deviceID": "AA:BB:CC:00:11:22",
        "features": 0x1C340405D4A00,
        "sourceVersion": "860.7.1",
        "displays": [{"widthPixels": 3840, "heightPixels": 2160}],
        "statusFlags": 4,
    }
    info.update(extra)
    return info


class Worker:
    """The AirPlay worker process, driven the way the host drives it."""

    def __init__(self, test, mdns_port=0):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)
        plugin = self.dir / "plugin"
        shutil.copytree(PLUGIN, plugin, ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copytree(SDK, plugin / "portos_sdk", ignore=shutil.ignore_patterns("__pycache__"))
        launcher = self.dir / "launch.py"
        launcher.write_bytes(LAUNCHER.encode())
        self.data = self.dir / "data"
        self.data.mkdir()
        env = {k: v for k, v in os.environ.items() if not k.startswith("PYTHON")}
        self.proc = subprocess.Popen(
            [sys.executable, "-E", "-s", "-B", str(launcher), str(plugin), str(mdns_port)],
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

    def notification(self, method, deadline_s=10, where=lambda params: True):
        deadline = time.monotonic() + deadline_s
        while True:
            for i, frame in enumerate(self.notifications):
                if frame.get("method") == method and where(frame.get("params")):
                    return self.notifications.pop(i)
            self.notifications.append(self._next(deadline))

    def start(self, config):
        init = self.call("initialize", {"supportedProtocolVersions": [1], "hostVersion": "test", "generationId": "g1"})
        assert init["result"]["protocolVersion"] == 1, init
        params = {"instanceId": "airplay", "configRevision": "sha256:x", "dataDirectory": str(self.data), "config": config}
        return self.call("instance/start", params)

    def routes(self):
        return {r["nativeId"]: r for r in self.call("routes/enumerate", {"instanceId": "airplay"})["result"]["routes"]}

    def query(self, native):
        return self.call("attributes/query", {"instanceId": "airplay", "nativeId": native})


class AirPlayTests(unittest.TestCase):
    def receiver(self, **kwargs):
        device = FakeAirPlay(**kwargs).start()
        self.addCleanup(device.stop)
        return device

    def responder(self, receivers, **kwargs):
        responder = FakeResponder(receivers, **kwargs).start()
        self.addCleanup(responder.stop)
        return responder

    def discovered(self, responder, **config):
        w = Worker(self, responder.address[1])
        config = dict({"discovery_timeout_ms": 400, "request_timeout_ms": 2000, "poll_interval_ms": 0}, **config)
        result = w.start(config)
        self.assertEqual(result.get("result"), {}, result)
        return w

    def error(self, reply):
        self.assertIn("error", reply, reply)
        return reply["error"]["data"]["type"], reply["error"]["data"].get("reason")

    def assertReadOnly(self, *devices):
        for device in devices:
            self.assertTrue(all(r == ("GET", "/info") for r in device.requests), device.requests)

    def test_a_discovered_receiver_becomes_a_connectivity_route(self):
        tv = self.receiver(info=apple_tv_info())
        txt = {"deviceid": "AA:BB:CC:00:11:22", "model": "AppleTV14,1", "features": "0x4A7FDFD5,0x3C155FDE", "flags": "0x244", "srcvers": "860.7.1"}
        responder = self.responder([{"name": "Den", "address": "127.0.0.1", "port": tv.port, "txt": txt}])
        w = self.discovered(responder)
        self.assertEqual(
            w.routes(),
            {
                "aa-bb-cc-00-11-22": {
                    "nativeId": "aa-bb-cc-00-11-22",
                    "displayName": "Den",
                    "interfaces": [{"name": PREFIX + "connectivity", "version": "1.0"}],
                    "availability": "ready",
                    "attributes": {"reachability": {"value": "OK"}},
                    "ontologicalTypes": ["STREAMING_DEVICE"],
                    "manufacturer": "Apple",
                    "model": "AppleTV14,1",
                }
            },
        )
        self.assertEqual(w.query("aa-bb-cc-00-11-22")["result"]["attributes"], {"reachability": {"value": "OK"}})
        self.assertEqual(tv.requests, [("GET", "/info")], "/info is read once, then only the port is checked")
        self.assertEqual(w.call("instance/health", {"instanceId": "airplay"})["result"], {"status": "ok"})

    def test_info_wins_over_txt(self):
        tv = self.receiver(info={"name": "Living Room", "model": "55X400", "manufacturer": "TCL", "deviceID": "02:00:00:00:00:71"})
        txt = {"deviceid": "02:00:00:00:00:71", "model": "OLDMODEL", "manufacturer": "Old Name"}
        responder = self.responder([{"name": "Living Room", "address": "127.0.0.1", "port": tv.port, "txt": txt}])
        route = self.discovered(responder).routes()["02-00-00-00-00-71"]
        self.assertEqual((route["manufacturer"], route["model"], route["ontologicalTypes"]), ("TCL", "55X400", ["TELEVISION"]))
        self.assertNotIn("macAddresses", route, "a made-up (locally administered) device ID is no MAC address")
        self.assertReadOnly(tv)

    def test_a_device_id_that_is_a_hardware_address_is_its_mac(self):
        speaker = self.receiver(info={"name": "Kitchen", "model": "Era 100", "manufacturer": "Sonos", "deviceID": "00:0E:58:A0:B1:C2"})
        txt = {"deviceid": "00:0E:58:A0:B1:C2", "manufacturer": "Sonos", "model": "Era 100"}
        responder = self.responder([{"name": "Kitchen", "address": "127.0.0.1", "port": speaker.port, "txt": txt}])
        route = self.discovered(responder).routes()["00-0e-58-a0-b1-c2"]
        self.assertEqual(route["macAddresses"], ["00:0e:58:a0:b1:c2"])

    def test_a_receiver_that_refuses_info_is_described_by_its_txt_record(self):
        mac = self.receiver(refuse=True)
        txt = {"deviceid": "02:00:00:00:00:72", "model": "MacBookPro18,2", "srcvers": "980.77.5", "features": "0x4A7FCA00,0xBC354BD0"}
        responder = self.responder([{"name": "Sam\u2019s Mac. Pro (2)", "address": "127.0.0.1", "port": mac.port, "txt": txt}])
        route = self.discovered(responder).routes()["02-00-00-00-00-72"]
        self.assertEqual(route["displayName"], "Sam\u2019s Mac. Pro (2)", "the instance name is one label, dots and all")
        self.assertEqual((route["manufacturer"], route["model"], route["ontologicalTypes"]), ("Apple", "MacBookPro18,2", ["COMPUTER"]))
        self.assertEqual(route["attributes"], {"reachability": {"value": "OK"}}, "a refusal is an answer")
        self.assertEqual(mac.requests, [("GET", "/info")])

    def test_several_receivers_answering_with_junk_and_duplicates_are_each_one_route(self):
        speaker = self.receiver(info={"name": "Kitchen", "model": "Era 100", "manufacturer": "Sonos", "deviceID": "02:00:00:00:00:86"})
        stick = self.receiver(info={"name": "Bedroom TV", "model": "AFTKRT", "manufacturer": "Amazon", "deviceID": "02:00:00:00:00:80"})
        receivers = [
            {"name": "Kitchen", "address": "127.0.0.1", "port": speaker.port, "txt": {"deviceid": "02:00:00:00:00:86", "manufacturer": "Sonos", "model": "Era 100"}},
            {"name": "Bedroom TV", "address": "127.0.0.1", "port": stick.port, "txt": {"deviceid": "02:00:00:00:00:80", "manufacturer": "Amazon", "model": "AFTKRT"}},
        ]
        responder = self.responder(receivers, split=True)
        routes = self.discovered(responder).routes()
        self.assertEqual(
            {n: (r["displayName"], r["ontologicalTypes"]) for n, r in routes.items()},
            {"02-00-00-00-00-86": ("Kitchen", ["SPEAKER"]), "02-00-00-00-00-80": ("Bedroom TV", ["STREAMING_DEVICE"])},
        )
        self.assertReadOnly(speaker, stick)

    def test_a_receiver_that_stops_answering_is_kept_and_published_unreachable(self):
        tv = self.receiver(info=apple_tv_info())
        responder = self.responder([{"name": "Den", "address": "127.0.0.1", "port": tv.port, "txt": {"deviceid": "AA:BB:CC:00:11:22"}}])
        w = self.discovered(responder, poll_interval_ms=100, discovery_timeout_ms=200, request_timeout_ms=1000)
        native = "aa-bb-cc-00-11-22"
        self.assertEqual(w.routes()[native]["availability"], "ready")
        # The receiver goes away and stops answering mDNS too.
        tv.stop()
        responder.stop()
        changed = w.notification("attributes/changed", 20, lambda p: p["nativeId"] == native)["params"]
        self.assertEqual(changed["attributes"], {"reachability": {"value": "UNREACHABLE"}})
        w.notification("routes/changed", 10)
        route = w.routes()[native]
        self.assertEqual((route["availability"], route["attributes"]), ("unavailable", {"reachability": {"value": "UNREACHABLE"}}))
        self.assertEqual(self.error(w.query(native)), ("UNAVAILABLE", "DEVICE_UNREACHABLE"))

    def test_a_query_finds_a_receiver_unreachable_and_publishes_it(self):
        tv = self.receiver(info=apple_tv_info())
        responder = self.responder([{"name": "Den", "address": "127.0.0.1", "port": tv.port, "txt": {"deviceid": "AA:BB:CC:00:11:22"}}])
        w = self.discovered(responder, request_timeout_ms=1000)
        tv.stop()
        self.assertEqual(self.error(w.query("aa-bb-cc-00-11-22")), ("UNAVAILABLE", "DEVICE_UNREACHABLE"))
        self.assertEqual(w.notification("attributes/changed")["params"]["attributes"], {"reachability": {"value": "UNREACHABLE"}})

    def test_configured_hosts_are_read_without_discovery(self):
        tv = self.receiver(info={"name": "Lounge", "model": "OLED55C3", "manufacturer": "LG Electronics", "deviceID": "02:00:00:00:00:10"})
        mac = self.receiver(refuse=True)
        gone = closed_port()
        # The responder answers only the query sent to the Mac's own address,
        # standing in for the Mac's mDNS responder.
        responder = self.responder([{"name": "Studio", "address": "127.0.0.1", "port": mac.port, "txt": {"deviceid": "02:00:00:00:00:11", "model": "Mac14,13"}}])
        w = Worker(self, responder.address[1])
        hosts = [f"127.0.0.1:{tv.port}", f"127.0.0.1:{mac.port}", f"127.0.0.1:{gone}"]
        self.assertEqual(w.start({"hosts": hosts, "poll_interval_ms": 0, "request_timeout_ms": 1000, "discovery_timeout_ms": 1500}).get("result"), {})
        routes = w.routes()
        summary = {n: (r["displayName"], r.get("manufacturer"), r.get("model"), r["ontologicalTypes"], r["availability"]) for n, r in routes.items()}
        self.assertEqual(
            summary,
            {
                "02-00-00-00-00-10": ("Lounge", "LG Electronics", "OLED55C3", ["TELEVISION"], "ready"),
                "02-00-00-00-00-11": ("Studio", "Apple", "Mac14,13", ["COMPUTER"], "ready"),
                f"host-127-0-0-1-{gone}": ("127.0.0.1", None, None, ["SPEAKER"], "unavailable"),
            },
        )
        self.assertEqual(routes[f"host-127-0-0-1-{gone}"]["attributes"], {"reachability": {"value": "UNREACHABLE"}})
        self.assertEqual(responder.queries, 1, "only the receiver that refused /info is asked over mDNS")
        self.assertReadOnly(tv, mac)

    def test_a_configured_receiver_that_goes_away_keeps_its_id(self):
        tv = self.receiver(info=apple_tv_info())
        w = Worker(self)
        self.assertEqual(w.start({"hosts": [f"127.0.0.1:{tv.port}"], "poll_interval_ms": 100, "request_timeout_ms": 1000}).get("result"), {})
        self.assertEqual(list(w.routes()), ["aa-bb-cc-00-11-22"])
        tv.stop()
        changed = w.notification("attributes/changed", 20)["params"]
        self.assertEqual((changed["nativeId"], changed["attributes"]), ("aa-bb-cc-00-11-22", {"reachability": {"value": "UNREACHABLE"}}))
        self.assertEqual({n: r["displayName"] for n, r in w.routes().items()}, {"aa-bb-cc-00-11-22": "Den"})

    def test_unknown_receivers_messages_and_bad_config(self):
        tv = self.receiver(info=apple_tv_info())
        w = Worker(self)
        self.assertEqual(w.start({"hosts": [f"127.0.0.1:{tv.port}"], "poll_interval_ms": 0}).get("result"), {})
        self.assertEqual(self.error(w.query("no-such-receiver"))[0], "NOT_FOUND")
        msg = {"header": {"namespace": PREFIX + "speaker", "name": "set-volume", "version": "1.0"}, "body": {"volume": 10}}
        reply = w.call("message/dispatch", {"instanceId": "airplay", "localRouteId": "aa-bb-cc-00-11-22", "dispatchId": "d1", "timeoutMs": 5000, "message": msg})
        self.assertEqual(self.error(reply)[0], "UNSUPPORTED")
        self.assertReadOnly(tv)
        bad = Worker(self)
        self.assertEqual(self.error(bad.start({"hosts": "192.168.1.40"}))[0], "INVALID_CONFIG")

    def test_nothing_answering_is_degraded(self):
        responder = self.responder([])
        w = self.discovered(responder)
        self.assertEqual(w.routes(), {})
        health = w.call("instance/health", {"instanceId": "airplay"})["result"]
        self.assertEqual(health["status"], "degraded")


class DiscoveryTests(unittest.TestCase):
    def responder(self, receivers, **kwargs):
        responder = FakeResponder(receivers, **kwargs).start()
        self.addCleanup(responder.stop)
        return responder

    def test_receivers_answering_mdns_are_found_once_each(self):
        receivers = [
            {"name": "Mr. Speaker", "address": "192.168.1.86", "port": 7000, "txt": {"deviceid": "02:00:00:00:00:86", "Manufacturer": "Sonos", "model": "Roam", "flags": "0x4"}},
            {"name": "Den", "address": "192.168.1.70", "port": 7000, "txt": {"deviceid": "AA:BB:CC:00:11:22", "model": "AppleTV14,1"}},
        ]
        found = airplay_discovery.discover(timeout=0.5, address=self.responder(receivers).address)
        self.assertEqual(
            found,
            [
                {"address": "192.168.1.70", "port": 7000, "name": "Den", "txt": {"deviceid": "AA:BB:CC:00:11:22", "model": "AppleTV14,1"}},
                {"address": "192.168.1.86", "port": 7000, "name": "Mr. Speaker", "txt": {"deviceid": "02:00:00:00:00:86", "manufacturer": "Sonos", "model": "Roam", "flags": "0x4"}},
            ],
        )

    def test_a_reply_split_across_packets_is_pooled(self):
        receivers = [{"name": "Den", "address": "192.168.1.70", "port": 7000, "txt": {"deviceid": "AA:BB:CC:00:11:22"}}]
        found = airplay_discovery.discover(timeout=0.5, address=self.responder(receivers, split=True).address)
        self.assertEqual([(d["name"], d["address"]) for d in found], [("Den", "192.168.1.70")])

    def test_a_lost_query_is_asked_again(self):
        receivers = [{"name": "Den", "address": "192.168.1.70", "port": 7000, "txt": {"deviceid": "AA:BB:CC:00:11:22"}}]
        responder = self.responder(receivers, ignore=1)
        found = airplay_discovery.discover(timeout=1.8, address=responder.address)
        self.assertEqual([d["name"] for d in found], ["Den"])
        self.assertGreaterEqual(responder.queries, 2)

    def test_nothing_answering_is_an_empty_list(self):
        self.assertEqual(airplay_discovery.discover(timeout=0.5, address=self.responder([]).address), [])

    def test_malformed_packets_are_rejected(self):
        for bad in (b"", b"\x00" * 11, b"\x00\x01\x84\x00\x00\x00\x00\x01\x00\x00\x00\x00\x05abc"):
            with self.assertRaises(ValueError):
                airplay_discovery.parse_response(bad)


class InfoTests(unittest.TestCase):
    def receiver(self, **kwargs):
        device = FakeAirPlay(**kwargs).start()
        self.addCleanup(device.stop)
        return device

    def test_info_is_a_binary_property_list(self):
        tv = self.receiver(info=apple_tv_info())
        info = airplay_discovery.fetch_info("127.0.0.1", tv.port, 2.0)
        self.assertEqual((info["name"], info["model"], info["deviceID"]), ("Den", "AppleTV14,1", "AA:BB:CC:00:11:22"))
        self.assertEqual(tv.requests, [("GET", "/info")])

    def test_an_xml_property_list_is_read_too(self):
        tv = self.receiver(body=plistlib.dumps({"name": "Den", "deviceID": "AA:BB:CC:00:11:22"}))
        self.assertEqual(airplay_discovery.fetch_info("127.0.0.1", tv.port, 2.0)["name"], "Den")

    def test_failures_say_whether_the_receiver_answered(self):
        refused = self.receiver(refuse=True)
        garbage = self.receiver(body=b"not a plist")
        huge = self.receiver(body=b"\x00" * (airplay_discovery.MAX_INFO_BYTES + 10))
        array = self.receiver(body=plistlib.dumps([1, 2], fmt=plistlib.FMT_BINARY))
        cases = [(refused.port, 403), (garbage.port, 200), (huge.port, 200), (array.port, 200), (closed_port(), None)]
        for port, status in cases:
            with self.assertRaises(airplay_discovery.InfoError) as caught:
                airplay_discovery.fetch_info("127.0.0.1", port, 2.0)
            self.assertEqual(caught.exception.status, status, port)
        self.assertFalse(airplay_discovery.reachable("127.0.0.1", closed_port(), 2.0))
        self.assertTrue(airplay_discovery.reachable("127.0.0.1", refused.port, 2.0))


class MappingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.worker = load_worker()

    def device(self, model="", manufacturer="", txt=None):
        txt = dict(txt or {}, model=model, manufacturer=manufacturer)
        return self.worker.describe("192.168.1.9", 7000, "Receiver", txt, None)

    def test_the_kind_of_receiver_comes_from_its_model_and_manufacturer(self):
        kind = lambda model, manufacturer="": self.worker.ontological_types(self.device(model, manufacturer))  # noqa: E731
        cases = [
            ("AppleTV14,1", "", "STREAMING_DEVICE"),
            ("AudioAccessory6,1", "", "SPEAKER"),
            ("MacBookPro18,2", "", "COMPUTER"),
            ("Mac14,13", "", "COMPUTER"),
            ("iMac21,1", "", "COMPUTER"),
            ("AFTKRT", "Amazon", "STREAMING_DEVICE"),
            ("AFTMM", "", "STREAMING_DEVICE"),
            ("Era 100", "Sonos", "SPEAKER"),
            ("Roam 2", "Sonos", "SPEAKER"),
            ("AVR-X3800H", "Denon", "SPEAKER"),
            ("55X400", "TCL", "TELEVISION"),
            ("QN65Q80C", "Samsung", "TELEVISION"),
            ("OLED55C3", "LG Electronics", "TELEVISION"),
            ("KD-55X80K", "Sony", "TELEVISION"),
            ("V555-J01", "VIZIO", "TELEVISION"),
            ("Roku TV 7000X", "Roku", "TELEVISION"),
            ("3820X", "Roku", "STREAMING_DEVICE"),
            ("SmartTV 4K", "Unknown Co", "TELEVISION"),
            ("Mystery", "Unknown Co", "SPEAKER"),
            ("", "", "SPEAKER"),
        ]
        for model, manufacturer, expected in cases:
            self.assertEqual(kind(model, manufacturer), [expected], (model, manufacturer))

    def test_apple_receivers_without_a_manufacturer_are_apple(self):
        for model in ("AppleTV11,1", "AudioAccessory5,1", "MacBookAir10,1", "iMac21,1", "Mac14,13"):
            self.assertEqual(self.device(model).manufacturer, "Apple", model)
        self.assertEqual(self.device("Roam 2").manufacturer, "")
        self.assertEqual(self.device("AppleTV11,1", "Somebody").manufacturer, "Somebody")

    def test_native_ids_are_route_safe(self):
        safe = self.worker.route_safe
        self.assertEqual(safe("AA:BB:CC:00:11:22"), "aa-bb-cc-00-11-22")
        self.assertEqual(safe("a/b\x00c:\nd"), "a-b-c-d")
        self.assertEqual(len(safe("ab" * 100)), 128)
        self.assertEqual(self.device(txt={"deviceid": "AA:BB:CC:00:11:22"}).native, "aa-bb-cc-00-11-22")
        self.assertEqual(self.device().native, "host-192-168-1-9-7000", "no device ID: the address names it")

    def test_info_values_are_cleaned_and_win_over_txt(self):
        fields = self.worker.info_fields({"name": "Den\x07\n", "model": 7, "manufacturer": "X" * 300, "deviceID": "AA:BB:CC:00:11:22"})
        self.assertEqual((fields["name"], fields["model"], len(fields["manufacturer"])), ("Den", "", 200))
        device = self.worker.describe("192.168.1.9", 7000, "", {"model": "TXTMODEL"}, fields)
        self.assertEqual((device.name, device.model, device.native), ("Den", "TXTMODEL", "aa-bb-cc-00-11-22"))
        route = self.worker.device_route(device.native, device)
        self.assertEqual((route["interfaces"], route["availability"]), ([{"name": PREFIX + "connectivity", "version": "1.0"}], "unavailable"))
        self.assertEqual(route["attributes"], {"reachability": {"value": "UNREACHABLE"}})


if __name__ == "__main__":
    unittest.main()
