"""L3: the IPP printer plugin against a fake IPP printer (test plan, M7).

Runs ``plugins/ipp-printer/worker.py`` as a real subprocess with the SDK
vendored beside it, drives it over stdio the way the host does, and checks
what reached the fake printer over HTTP. Discovery is checked against a
fake mDNS responder, and the worker's handling of printers that come and
go with discovery runs in process with the responder's address. Standard
library only:

    python -m unittest discover -s tests/python -p "test_ipp_printer.py"
"""

import asyncio
import importlib.util
import json
import os
import queue
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PLUGIN = REPO / "plugins" / "ipp-printer"
SDK = REPO / "sdk" / "python" / "portos_sdk"
sys.path.insert(0, str(REPO / "tests" / "fixtures" / "ipp-printer"))
sys.path.insert(0, str(PLUGIN))
# Importing from the plugin directory must not leave bytecode in it: the
# directory is what gets installed and signed.
sys.dont_write_bytecode = True

import ipp  # noqa: E402
import ipp_discovery  # noqa: E402
from fake_printer import GET_PRINTER_ATTRIBUTES, UUID, FakePrinter, FakeResponder, parse_request, printer_answer  # noqa: E402

PREFIX = "port1/systems/zero/capability-interfaces/"
NATIVE = UUID[len("urn:uuid:") :]


def load_worker():
    """The worker module, loaded by path: another plugin's tests may have
    imported a `worker` already."""
    sys.path.insert(0, str(SDK.parent))
    spec = importlib.util.spec_from_file_location("ipp_printer_worker", PLUGIN / "worker.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Worker:
    """The IPP printer worker process, driven the way the host drives it."""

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

    def notification(self, method, match=lambda params: True, deadline_s=10):
        """The first notification of ``method`` whose params ``match``,
        waiting for it until the deadline."""
        deadline = time.monotonic() + deadline_s
        while True:
            for i, frame in enumerate(self.notifications):
                if frame.get("method") == method and match(frame.get("params") or {}):
                    return self.notifications.pop(i)
            self.notifications.append(self._next(deadline))

    def start(self, config):
        init = self.call("initialize", {"supportedProtocolVersions": [1], "hostVersion": "test", "generationId": "g1"})
        assert init["result"]["protocolVersion"] == 1, init
        params = {"instanceId": "printers", "configRevision": "sha256:x", "dataDirectory": str(self.data), "config": config}
        return self.call("instance/start", params)

    def routes(self):
        return {r["nativeId"]: r for r in self.call("routes/enumerate", {"instanceId": "printers"})["result"]["routes"]}

    def query(self, native):
        return self.call("attributes/query", {"instanceId": "printers", "nativeId": native})


def error(reply):
    assert "error" in reply, reply
    data = reply["error"].get("data") or {}
    return data.get("type"), data.get("reason")


class CodecTests(unittest.TestCase):
    def test_a_get_printer_attributes_request_round_trips(self):
        data = ipp.get_printer_attributes_request("ipp://printer.local:631/ipp/print", 42)
        message = ipp.decode(data)
        self.assertEqual((message.version, message.code, message.request_id), ((1, 1), ipp.GET_PRINTER_ATTRIBUTES, 42))
        operation = message.values(ipp.OPERATION_ATTRIBUTES)
        self.assertEqual(list(operation)[:3], ["attributes-charset", "attributes-natural-language", "printer-uri"], "the order RFC 8011 requires")
        self.assertEqual(operation["printer-uri"], ["ipp://printer.local:631/ipp/print"])
        self.assertEqual(operation["requested-attributes"], ipp.REQUESTED)
        self.assertEqual(message.group(ipp.OPERATION_ATTRIBUTES)["requested-attributes"].tag, ipp.KEYWORD)
        # The fake printer's own decoder reads it the same way.
        operation_id, request_id, attrs = parse_request(data)
        self.assertEqual((operation_id, request_id, attrs["requested-attributes"]), (GET_PRINTER_ATTRIBUTES, 42, ipp.REQUESTED))

    def test_every_value_type_round_trips(self):
        groups = [
            (ipp.OPERATION_ATTRIBUTES, [(ipp.CHARSET, "attributes-charset", ["utf-8"])]),
            (
                ipp.PRINTER_ATTRIBUTES,
                [
                    (ipp.INTEGER, "marker-levels", [100, -1, -2, -3, 0]),
                    (ipp.ENUM, "printer-state", [5]),
                    (ipp.BOOLEAN, "printer-is-accepting-jobs", [False]),
                    (ipp.TEXT, "printer-state-message", ["Paper jam in tray 2 â€“ open cover"]),
                    (ipp.NAME, "printer-name", ["Office"]),
                    (ipp.KEYWORD, "printer-state-reasons", ["media-jam-error", "toner-low-warning"]),
                    (ipp.URI, "printer-uuid", [UUID]),
                    (ipp.NO_VALUE, "printer-location", [None]),
                ],
            ),
        ]
        message = ipp.decode(ipp.encode(0x0000, 7, groups))
        self.assertEqual(message.code, 0)
        self.assertEqual(
            message.values(),
            {
                "marker-levels": [100, -1, -2, -3, 0],
                "printer-state": [5],
                "printer-is-accepting-jobs": [False],
                "printer-state-message": ["Paper jam in tray 2 â€“ open cover"],
                "printer-name": ["Office"],
                "printer-state-reasons": ["media-jam-error", "toner-low-warning"],
                "printer-uuid": [UUID],
                "printer-location": [None],
            },
        )
        self.assertEqual(message.values(ipp.OPERATION_ATTRIBUTES), {"attributes-charset": ["utf-8"]})

    def test_a_printer_answer_with_collections_and_unknown_tags_decodes(self):
        printer = FakePrinter()
        self.addCleanup(printer.stop)
        values = ipp.decode(printer.response(9)).values()
        self.assertEqual(values["printer-name"], ["Office Printer"], "nameWithLanguage gives the name")
        self.assertEqual(values["printer-state"], [3])
        self.assertEqual(values["printer-state-reasons"], ["none"])
        self.assertEqual(values["printer-is-accepting-jobs"], [True])
        self.assertEqual(values["marker-names"], ["Black Toner", "Cyan Toner"])
        self.assertEqual(values["marker-levels"], [80, 5])
        self.assertEqual(values["media-col-default"], [{}], "a collection is skipped, members and nested collections too")
        self.assertNotIn("x-dimension", values)
        self.assertNotIn("media-type", values)
        self.assertEqual(values["printer-firmware-version"], [b"\x01\x02\x03"])
        self.assertEqual(values["x-vendor-thing"], [b"\xff\x00\xfe"], "an unknown tag gives its raw bytes")
        self.assertEqual(values["x-vendor-list"], ["a", "b"], "attributes after them still decode")

    def test_malformed_messages_are_refused(self):
        good = ipp.encode(0, 1, [(ipp.PRINTER_ATTRIBUTES, [(ipp.KEYWORD, "a", ["b", "c"])])])
        bad = {
            "short header": good[:5],
            "no end tag": good[:-1],
            "truncated value": good[:-3],
            "value before a group": struct.pack(">BBHI", 1, 1, 0, 1) + b"\x44\x00\x01a\x00\x01b\x03",
            "additional value first": struct.pack(">BBHI", 1, 1, 0, 1) + b"\x04\x44\x00\x00\x00\x01b\x03",
            "collection never closed": struct.pack(">BBHI", 1, 1, 0, 1) + b"\x04\x34\x00\x01c\x00\x00\x03",
            "collection end alone": struct.pack(">BBHI", 1, 1, 0, 1) + b"\x04\x37\x00\x01c\x00\x00\x03",
        }
        for what, data in bad.items():
            with self.assertRaises(ValueError, msg=what):
                ipp.decode(data)

    def test_printer_addresses(self):
        self.assertEqual(ipp.split_uri("ipp://192.168.1.40:631/ipp/print"), ("192.168.1.40", 631, "/ipp/print"))
        self.assertEqual(ipp.split_uri("ipp://printer.local/ipp/print/2"), ("printer.local", 631, "/ipp/print/2"))
        self.assertEqual(ipp.split_uri("192.168.1.40"), ("192.168.1.40", 631, "/ipp/print"))
        self.assertEqual(ipp.split_uri("192.168.1.40:8631"), ("192.168.1.40", 8631, "/ipp/print"))
        self.assertEqual(ipp.split_uri("http://[fd00::40]:631/ipp/print"), ("fd00::40", 631, "/ipp/print"))
        for bad in ("ipps://192.168.1.40/ipp/print", "ipp://user:pw@192.168.1.40/", "ipp:///ipp/print", "ipp://192.168.1.40:99999/", "ipp://192.168.1.40/?x=1"):
            with self.assertRaises(ValueError, msg=bad):
                ipp.split_uri(bad)


class WorkerFunctionTests(unittest.TestCase):
    def test_native_ids_make_and_model_and_supplies(self):
        worker = load_worker()
        self.assertEqual(worker.route_safe(UUID), NATIVE)
        self.assertEqual(worker.route_safe("URN:UUID:AB/CD:EF\x01\n1"), "ab-cd-ef-1")
        self.assertEqual(len(worker.route_safe("x" * 300)), 128)
        self.assertEqual(worker.split_make_and_model("Acme LaserWriter 9000 series"), ("Acme", "LaserWriter 9000 series"))
        self.assertEqual(worker.split_make_and_model("LaserWriter"), (None, "LaserWriter"))
        self.assertEqual(worker.split_make_and_model(""), (None, None))
        supplies = worker.supplies(
            {
                "marker-names": ["K", "C", "M", "Y", "Waste"],
                "marker-levels": [10, -1, -2, -3],
                "marker-low-levels": [10, 15, 15, 15, 5],
                "marker-colors": ["#000000", "#00FFFF", "#FF00FF", "#FFFF00", "none"],
                "marker-types": ["toner", "toner", "toner", "toner", "waste-toner"],
            }
        )
        self.assertEqual([(s["levelPercent"], s["low"]) for s in supplies], [(10, True), (None, False), (None, False), (None, False), (None, False)])
        self.assertEqual(supplies[4], {"name": "Waste", "color": None, "type": "waste-toner", "levelPercent": None, "low": False})


class WorkerTests(unittest.TestCase):
    def printer(self, **fields):
        printer = FakePrinter()
        for key, value in fields.items():
            setattr(printer, key, value)
        self.addCleanup(printer.stop)
        return printer.start()

    def started(self, *printers, **config):
        w = Worker(self)
        config = {"hosts": [p.uri for p in printers], "poll_interval_ms": 0, "request_timeout_ms": 3000, **config}
        result = w.start(config)
        self.assertEqual(result.get("result"), {}, result)
        return w

    def test_a_printer_becomes_a_read_only_connectivity_route(self):
        printer = self.printer()
        w = self.started(printer)
        route = w.routes()[NATIVE]
        self.assertEqual([i["name"] for i in route["interfaces"]], [PREFIX + "connectivity"])
        self.assertEqual(route["displayName"], "Office Printer")
        self.assertEqual((route["manufacturer"], route["model"]), ("Acme", "LaserWriter 9000 series"))
        self.assertEqual(route["ontologicalTypes"], ["PRINTER"])
        self.assertEqual(route["availability"], "ready")
        self.assertEqual(
            route["attributes"],
            {
                "reachability": {"value": "OK"},
                "printer-state": {"value": "idle"},
                "state-reasons": {"value": []},
                "state-message": {"value": ""},
                "accepting-jobs": {"value": True},
                "location": {"value": "Second floor"},
                "supplies": {
                    "value": [
                        {"name": "Black Toner", "color": "#000000", "type": "toner", "levelPercent": 80, "low": False},
                        {"name": "Cyan Toner", "color": "#00FFFF", "type": "toner", "levelPercent": 5, "low": True},
                    ]
                },
            },
        )
        # Read only: Get-Printer-Attributes is all that reached the printer.
        self.assertEqual(set(printer.operations()), {GET_PRINTER_ATTRIBUTES})
        path, content_type, _, attrs = printer.requests[0]
        self.assertEqual((path, content_type), ("/ipp/print", "application/ipp"))
        self.assertEqual(attrs["printer-uri"], [printer.uri])
        self.assertEqual(attrs["requested-attributes"], ipp.REQUESTED)
        # No messages.
        msg = {"header": {"namespace": PREFIX + "connectivity", "name": "print", "version": "1.0"}, "body": {}}
        reply = w.call("message/dispatch", {"instanceId": "printers", "localRouteId": NATIVE, "dispatchId": "d1", "timeoutMs": 5000, "message": msg})
        self.assertEqual(error(reply)[0], "UNSUPPORTED")
        self.assertEqual(set(printer.operations()), {GET_PRINTER_ATTRIBUTES})

    def test_unknown_levels_have_no_percentage_and_low_follows_the_printers_mark(self):
        printer = self.printer(
            markers=[
                ("Black", 10, 10, "#000000", "toner"),
                ("Cyan", -1, 10, "#00FFFF", "toner"),
                ("Magenta", -2, 10, "#FF00FF", "toner"),
                ("Yellow", -3, 10, "#FFFF00", "toner"),
                ("Drum", 11, 10, "none", "opc"),
            ],
            reasons=["toner-low-warning", "none"],
            state=4,
            message="Printing page 2",
        )
        w = self.started(printer)
        attrs = w.query(NATIVE)["result"]["attributes"]
        self.assertEqual(
            [(s["name"], s["levelPercent"], s["low"]) for s in attrs["supplies"]["value"]],
            [("Black", 10, True), ("Cyan", None, False), ("Magenta", None, False), ("Yellow", None, False), ("Drum", 11, False)],
        )
        self.assertIsNone(attrs["supplies"]["value"][4]["color"])
        self.assertEqual(attrs["state-reasons"], {"value": ["toner-low-warning"]})
        self.assertEqual((attrs["printer-state"], attrs["state-message"]), ({"value": "processing"}, {"value": "Printing page 2"}))

    def test_query_reads_the_printer_again(self):
        printer = self.printer()
        w = self.started(printer)
        reads = len(printer.requests)
        printer.state, printer.accepting = 5, False
        attrs = w.query(NATIVE)["result"]["attributes"]
        self.assertEqual((attrs["printer-state"], attrs["accepting-jobs"]), ({"value": "stopped"}, {"value": False}))
        self.assertEqual(len(printer.requests), reads + 1)
        published = w.notification("attributes/changed")["params"]
        self.assertEqual((published["nativeId"], published["attributes"]["printer-state"]), (NATIVE, {"value": "stopped"}))

    def test_changes_are_published_while_polling(self):
        printer = self.printer()
        w = self.started(printer, poll_interval_ms=100)
        printer.state, printer.reasons = 4, ["media-empty-warning"]
        changed = w.notification("attributes/changed", lambda p: p["attributes"].get("printer-state") == {"value": "processing"})["params"]
        self.assertEqual((changed["nativeId"], changed["attributes"]["state-reasons"]), (NATIVE, {"value": ["media-empty-warning"]}))
        printer.markers = [("Black Toner", 3, 10, "#000000", "toner")]
        changed = w.notification("attributes/changed", lambda p: len(p["attributes"]["supplies"]["value"]) == 1)["params"]
        self.assertGreater(changed["revision"], 1)
        self.assertEqual(changed["attributes"]["supplies"]["value"][0]["low"], True)

    def test_an_unreachable_printer_is_unavailable(self):
        printer = self.printer()
        w = self.started(printer, poll_interval_ms=100)
        printer.stop()
        w.notification("routes/changed")
        changed = w.notification("attributes/changed")["params"]
        self.assertEqual(changed["attributes"], {"reachability": {"value": "UNREACHABLE"}})
        route = w.routes()[NATIVE]
        self.assertEqual((route["availability"], route["displayName"]), ("unavailable", "Office Printer"), "kept, with the name it had")
        self.assertEqual(error(w.query(NATIVE)), ("UNAVAILABLE", "DEVICE_UNREACHABLE"))
        self.assertEqual(w.call("instance/health", {"instanceId": "printers"})["result"]["status"], "degraded")

    def test_an_ipp_error_status_is_unavailable_with_the_status(self):
        printer = self.printer()
        w = self.started(printer)
        printer.status = 0x0403  # client-error-not-authorized
        self.assertEqual(error(w.query(NATIVE)), ("UNAVAILABLE", "IPP_STATUS_0403"))
        route = w.routes()[NATIVE]
        self.assertEqual(route["availability"], "unavailable")
        self.assertEqual(route["attributes"]["reachability"], {"value": "OK"}, "it answered")
        printer.status, printer.http_status = 0, 401
        self.assertEqual(error(w.query(NATIVE)), ("UNAVAILABLE", "HTTP_STATUS_401"))
        printer.http_status = 200
        self.assertIn("result", w.query(NATIVE))

    def test_configured_hosts_in_every_form(self):
        a = self.printer(uuid=None, name=None, make_and_model="LaserWriter")
        b = self.printer(path="/ipp/print/2", uuid="urn:uuid:7E0D/3B1A")
        w = Worker(self)
        reply = w.start({"hosts": [a.host, f"http://{b.host}/ipp/print/2", a.uri], "poll_interval_ms": 0})
        self.assertEqual(reply.get("result"), {}, reply)
        routes = w.routes()
        a_native = f"host-127.0.0.1-{a.port}"
        self.assertEqual(sorted(routes), sorted([a_native, "7e0d-3b1a"]), "the same printer twice is one route")
        self.assertEqual(routes[a_native]["displayName"], "127.0.0.1", "no printer-name: its address")
        self.assertEqual((routes[a_native].get("manufacturer"), routes[a_native]["model"]), (None, "LaserWriter"))
        self.assertEqual(b.requests[0][0], "/ipp/print/2")
        self.assertEqual(error(w.query("no-such-printer"))[0], "NOT_FOUND")

    def test_bad_hosts_are_invalid_config(self):
        for hosts in ("192.168.1.40", ["ipps://192.168.1.40/ipp/print"], ["ipp://user:pw@192.168.1.40/"], [""]):
            w = Worker(self)
            reply = w.start({"hosts": hosts})
            self.assertEqual(error(reply)[0], "INVALID_CONFIG", (hosts, reply))


class DiscoveryTests(unittest.TestCase):
    def responder(self, printers, **kwargs):
        responder = FakeResponder(printers, **kwargs).start()
        self.addCleanup(responder.stop)
        return responder

    def test_printers_answering_mdns_are_found_once_each(self):
        responder = self.responder(
            [
                printer_answer("Office Printer", 631, uuid="2c1a4f9e-0b7d-4e33-9a51-6d2f0c8e7b10", address="192.168.1.40", note="Second floor"),
                printer_answer("Hall Inkjet", 8631, rp=None, address="192.168.1.41", ty="Example InkStar 200"),
            ]
        )
        found = ipp_discovery.discover(timeout=1.0, address=responder.address)
        self.assertEqual(
            found,
            [
                {"address": "192.168.1.41", "port": 8631, "path": "", "name": "Hall Inkjet", "make_and_model": "Example InkStar 200", "uuid": "", "location": ""},
                {
                    "address": "192.168.1.40",
                    "port": 631,
                    "path": "ipp/print",
                    "name": "Office Printer",
                    "make_and_model": "Acme LaserWriter 9000 series",
                    "uuid": "2c1a4f9e-0b7d-4e33-9a51-6d2f0c8e7b10",
                    "location": "Second floor",
                },
            ],
        )

    def test_a_lost_query_is_asked_again(self):
        responder = self.responder([printer_answer("Office Printer", 631)], ignore=1)
        found = ipp_discovery.discover(timeout=1.8, address=responder.address)
        self.assertEqual([p["name"] for p in found], ["Office Printer"])
        self.assertGreaterEqual(responder.queries, 2)

    def test_nothing_answering_is_an_empty_list(self):
        responder = self.responder([])
        self.assertEqual(ipp_discovery.discover(timeout=0.5, address=responder.address), [])


class Ctx:
    """The host side of an in-process worker: what it was told."""

    def __init__(self):
        self.routes_changed_at = []
        self.published = []

    async def routes_changed(self, revision):
        self.routes_changed_at.append(revision)

    async def publish_attributes(self, native, revision, attributes):
        self.published.append((native, revision, attributes))


class DiscoveredWorkerTests(unittest.TestCase):
    """The worker with discovery, in process: the mDNS address is the fake
    responder's."""

    def test_a_printer_that_misses_an_mdns_round_is_kept(self):
        worker = load_worker()
        printer = FakePrinter().start()
        self.addCleanup(printer.stop)
        responder = FakeResponder([printer_answer("Office Printer", printer.port, uuid=UUID[len("urn:uuid:") :])]).start()
        self.addCleanup(responder.stop)
        threads = threading.active_count()

        async def scenario():
            ctx = Ctx()
            printers = worker.Printers()
            printers.mdns_address = responder.address
            await printers.start(ctx, {"poll_interval_ms": 0, "discovery_timeout_ms": 500, "request_timeout_ms": 2000})
            [route] = await printers.enumerate_routes()
            self.assertEqual((route["nativeId"], route["displayName"], route["availability"]), (NATIVE, "Office Printer", "ready"))
            self.assertEqual(printer.requests[0][0], "/ipp/print", "the path from TXT rp")

            # No answer this round: kept, and still read.
            responder.printers = []
            before = printers.snapshot()
            await printers.refresh()
            await printers.publish_changes(before)
            [route] = await printers.enumerate_routes()
            self.assertEqual((route["nativeId"], route["availability"]), (NATIVE, "ready"))
            self.assertEqual(ctx.routes_changed_at, [])

            # Gone: kept, unreachable.
            printer.stop()
            before = printers.snapshot()
            await printers.refresh()
            await printers.publish_changes(before)
            [route] = await printers.enumerate_routes()
            self.assertEqual((route["nativeId"], route["availability"]), (NATIVE, "unavailable"))
            self.assertEqual(route["attributes"], {"reachability": {"value": "UNREACHABLE"}})
            self.assertEqual(len(ctx.routes_changed_at), 1)
            self.assertEqual(ctx.published[-1][2], {"reachability": {"value": "UNREACHABLE"}})
            self.assertEqual(await printers.health(), {"status": "degraded", "detail": "no printer could be read"})
            await printers.stop()

        asyncio.run(scenario())
        self.assertLessEqual(threading.active_count(), threads, "no thread left behind")

    def test_a_printer_that_answers_carries_its_neighbor_table_mac(self):
        from unittest import mock

        worker = load_worker()
        printer = FakePrinter().start()
        self.addCleanup(printer.stop)
        responder = FakeResponder([printer_answer("Office Printer", printer.port, uuid=NATIVE)]).start()
        self.addCleanup(responder.stop)

        async def scenario():
            printers = worker.Printers()
            printers.mdns_address = responder.address
            with mock.patch.object(worker, "neighbor_mac", side_effect=["00:1a:11:00:00:63", None]) as table:
                await printers.start(Ctx(), {"poll_interval_ms": 0, "discovery_timeout_ms": 500, "request_timeout_ms": 2000})
                [route] = await printers.enumerate_routes()
                self.assertEqual(route["macAddresses"], ["00:1a:11:00:00:63"])
                await printers.refresh()
                [route] = await printers.enumerate_routes()
                self.assertEqual(route["macAddresses"], ["00:1a:11:00:00:63"], "kept when the table forgets it")
            table.assert_called_with("127.0.0.1")
            await printers.stop()

        asyncio.run(scenario())

    def test_nothing_on_the_network_is_degraded(self):
        worker = load_worker()
        responder = FakeResponder([]).start()
        self.addCleanup(responder.stop)

        async def scenario():
            printers = worker.Printers()
            printers.mdns_address = responder.address
            await printers.start(Ctx(), {"poll_interval_ms": 0, "discovery_timeout_ms": 300})
            self.assertEqual(await printers.enumerate_routes(), [])
            self.assertEqual((await printers.health())["status"], "degraded")
            await printers.stop()

        asyncio.run(scenario())


if __name__ == "__main__":
    unittest.main()
