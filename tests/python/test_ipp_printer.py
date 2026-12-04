"""L3: the IPP printer plugin against a fake IPP printer (test plan, M7).

Runs ``plugins/ipp-printer/worker.py`` as a real subprocess with the SDK
vendored beside it, drives it over stdio the way the host does, and checks
what reached the fake printer over HTTP. Nothing is printed: the fake
printer keeps each job's document, and the PWG raster pages the plugin
draws are read back with the fake's own reader. Discovery is checked against a
fake mDNS responder, and the worker's handling of printers that come and
go with discovery runs in process with the responder's address. Standard
library only:

    python -m unittest discover -s tests/python -p "test_ipp_printer.py"
"""

import asyncio
import base64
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
import zlib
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
import raster  # noqa: E402
from fake_printer import (  # noqa: E402
    CANCEL_JOB,
    GET_JOB_ATTRIBUTES,
    GET_PRINTER_ATTRIBUTES,
    PRINT_JOB,
    UUID,
    VALIDATE_JOB,
    FakePrinter,
    FakeResponder,
    integer,
    parse_request,
    printer_answer,
    read_pwg_raster,
    split_request,
)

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
    if reply["error"]["code"] == -32602:  # Standard JSON-RPC: no type in data.
        return "INVALID_PARAMS", data.get("reason")
    return data.get("type"), data.get("reason")


def dispatch(w, name, body, native=NATIVE, interface="printer"):
    w.next_dispatch = getattr(w, "next_dispatch", 0) + 1
    msg = {"header": {"namespace": PREFIX + interface, "name": name, "version": "1.0"}, "body": body}
    params = {"instanceId": "printers", "localRouteId": native, "dispatchId": f"d{w.next_dispatch}", "timeoutMs": 30000, "message": msg}
    return w.call("message/dispatch", params)


def png(width, height, color_type, depth, rows, filters=(0,), palette=None, transparency=None, interlace=0, crc_ok=True):
    """A PNG written here, apart from the plugin's decoder: ``rows`` are
    the unfiltered scanlines (bytes, samples packed), and row y is filtered
    with ``filters[y % len(filters)]``."""
    samples = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[color_type]
    bpp = max(1, samples * depth // 8)

    def paeth(a, b, c):
        p = a + b - c
        pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
        return a if pa <= pb and pa <= pc else b if pb <= pc else c

    out, prev = b"", bytes(len(rows[0]))
    for y, row in enumerate(rows):
        kind = filters[y % len(filters)]
        line = bytearray()
        for i, x in enumerate(row):
            a = row[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            predictor = (0, a, b, (a + b) // 2, paeth(a, b, c))[kind]
            line.append((x - predictor) & 0xFF)
        out += bytes([kind]) + bytes(line)
        prev = row

    def chunk(kind, body):
        crc = zlib.crc32(kind + body) ^ (0 if crc_ok else 1)
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", crc)

    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, depth, color_type, 0, 0, interlace))
    if palette is not None:
        data += chunk(b"PLTE", palette)
    if transparency is not None:
        data += chunk(b"tRNS", transparency)
    compressed = zlib.compress(out)
    return data + chunk(b"IDAT", compressed[:5]) + chunk(b"IDAT", compressed[5:]) + chunk(b"IEND", b"")


JPEG = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00" + bytes(range(64)) + b"\xff\xd9"  # only its first bytes matter to the plugin


def b64(data):
    return base64.b64encode(data).decode()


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

    def test_job_requests_carry_their_attributes_and_the_document_after_them(self):
        job = [(ipp.INTEGER, "copies", [2]), (ipp.KEYWORD, "sides", ["two-sided-long-edge"]), (ipp.KEYWORD, "media", ["iso_a4_210x297mm"])]
        data = ipp.job_request(ipp.PRINT_JOB, "ipp://printer.local:631/ipp/print", 5, "image/jpeg", "Holiday", job) + JPEG
        operation, request_id, attrs, document = split_request(data)
        self.assertEqual((operation, request_id, document), (PRINT_JOB, 5, JPEG))
        self.assertEqual(list(attrs)[:3], ["attributes-charset", "attributes-natural-language", "printer-uri"])
        self.assertEqual((attrs["job-name"], attrs["document-format"], attrs["requesting-user-name"]), (["Holiday"], ["image/jpeg"], ["portos"]))
        self.assertEqual((integer(attrs["copies"][0]), attrs["sides"], attrs["media"]), (2, ["two-sided-long-edge"], ["iso_a4_210x297mm"]))
        message = ipp.decode(ipp.job_request(ipp.VALIDATE_JOB, "ipp://p/ipp/print", 6, "image/jpeg", "x", job))
        self.assertEqual((message.code, sorted(message.values(ipp.JOB_ATTRIBUTES))), (VALIDATE_JOB, ["copies", "media", "sides"]))
        operation, _, attrs, _ = split_request(ipp.job_id_request(ipp.GET_JOB_ATTRIBUTES, "ipp://p/ipp/print", 7, 101))
        self.assertEqual((operation, integer(attrs["job-id"][0]), attrs["requested-attributes"]), (GET_JOB_ATTRIBUTES, 101, ipp.JOB_REQUESTED))
        operation, _, attrs, _ = split_request(ipp.job_id_request(ipp.CANCEL_JOB, "ipp://p/ipp/print", 8, 101))
        self.assertEqual((operation, integer(attrs["job-id"][0]), "requested-attributes" in attrs), (CANCEL_JOB, 101, False))

    def test_printer_addresses(self):
        self.assertEqual(ipp.split_uri("ipp://192.168.1.40:631/ipp/print"), ("192.168.1.40", 631, "/ipp/print"))
        self.assertEqual(ipp.split_uri("ipp://printer.local/ipp/print/2"), ("printer.local", 631, "/ipp/print/2"))
        self.assertEqual(ipp.split_uri("192.168.1.40"), ("192.168.1.40", 631, "/ipp/print"))
        self.assertEqual(ipp.split_uri("192.168.1.40:8631"), ("192.168.1.40", 8631, "/ipp/print"))
        self.assertEqual(ipp.split_uri("http://[fd00::40]:631/ipp/print"), ("fd00::40", 631, "/ipp/print"))
        for bad in ("ipps://192.168.1.40/ipp/print", "ipp://user:pw@192.168.1.40/", "ipp:///ipp/print", "ipp://192.168.1.40:99999/", "ipp://192.168.1.40/?x=1"):
            with self.assertRaises(ValueError, msg=bad):
                ipp.split_uri(bad)


class RasterTests(unittest.TestCase):
    """PNG decoding and PWG raster pages, against PNGs written by ``png``
    and pages read by the fake printer's reader."""

    def test_every_filter_gives_back_the_pixels(self):
        rows = [bytes((x * 37 + y * 11 + k * 101) % 256 for x in range(7) for k in range(3)) for y in range(6)]
        for filters in ((0,), (1,), (2,), (3,), (4,), (0, 1, 2, 3, 4, 2)):
            image = raster.decode_png(png(7, 6, 2, 8, rows, filters))
            self.assertEqual((image.width, image.height, image.channels, image.rows), (7, 6, 3, rows), filters)

    def test_each_color_type_comes_out_as_gray_or_rgb_on_white(self):
        gray = raster.decode_png(png(3, 1, 0, 8, [b"\x00\x80\xff"]))
        self.assertEqual((gray.channels, gray.rows), (1, [b"\x00\x80\xff"]))
        bits = raster.decode_png(png(10, 1, 0, 1, [b"\xa5\x40"], (1,)))
        self.assertEqual(bits.rows, [b"\xff\x00\xff\x00\x00\xff\x00\xff\x00\xff"], "1-bit gray, padded to a whole byte")
        deep = raster.decode_png(png(2, 1, 0, 16, [b"\x12\x34\xab\xcd"], (4,)))
        self.assertEqual(deep.rows, [b"\x12\xab"], "16-bit samples keep their high byte")
        alpha = raster.decode_png(png(3, 1, 4, 8, [b"\x00\xff\x00\x00\x00\x80"]))
        self.assertEqual(alpha.rows, [b"\x00\xff\x7f"], "opaque black, transparent, half black on white")
        rgba = raster.decode_png(png(2, 1, 6, 8, [b"\x10\x20\x30\xff\x00\x00\x00\x00"], (3,)))
        self.assertEqual((rgba.channels, rgba.rows), (3, [b"\x10\x20\x30\xff\xff\xff"]))
        palette = b"\xff\x00\x00\x00\x00\xff\x00\x00\x00"
        indexed = raster.decode_png(png(4, 1, 3, 2, [bytes([0b00011001])], palette=palette, transparency=b"\xff\xff\x00"))
        self.assertEqual(indexed.rows, [b"\xff\x00\x00\x00\x00\xff\xff\xff\xff\x00\x00\xff"], "2-bit indices; entry 2 is transparent")
        grays = raster.decode_png(png(2, 1, 3, 8, [b"\x01\x00"], palette=b"\x00\x00\x00\x80\x80\x80"))
        self.assertEqual((grays.channels, grays.rows), (1, [b"\x80\x00"]), "a gray palette gives a gray image")
        self.assertEqual(raster.to_gray(rgba).rows, [b"\x1d\xff"], "(77 R + 150 G + 29 B) / 256")
        self.assertEqual(raster.to_rgb(gray).rows, [b"\x00\x00\x00\x80\x80\x80\xff\xff\xff"])

    def test_what_cannot_be_drawn_is_refused(self):
        rows = [b"\x00" * 3]
        bad = {
            "not a PNG": JPEG,
            "interlaced": png(1, 1, 2, 8, rows, interlace=1),
            "damaged": png(1, 1, 2, 8, rows, crc_ok=False),
            "too many pixels": png(1, 1, 2, 8, rows)[:16] + struct.pack(">II", 3000, 2001) + png(1, 1, 2, 8, rows)[24:],
            "no such depth": png(1, 1, 2, 4, [b"\x00\x00"]),
            "truncated": png(1, 1, 2, 8, rows)[:40],
            "no palette": png(1, 1, 3, 8, [b"\x00"]),
            "unknown filter": png(1, 1, 2, 8, rows)[:33] + b"",
        }
        for what, data in bad.items():
            with self.assertRaises(raster.ImageError, msg=what):
                raster.decode_png(data)

    def test_a_page_has_the_image_fitted_and_centered_inside_the_margin(self):
        # Two pixels side by side: red, blue.
        image = raster.decode_png(png(2, 1, 2, 8, [b"\xff\x00\x00\x00\x00\xff"]))
        [page] = read_pwg_raster(raster.pwg_raster(image, "na_letter_8.5x11in", 300))
        self.assertEqual(
            {k: page[k] for k in ("media_class", "resolution", "page_size", "width", "height", "bits_per_color", "bytes_per_line", "color_space", "num_colors", "num_copies", "total_pages", "page_size_name")},
            {
                "media_class": "PwgRaster",
                "resolution": (300, 300),
                "page_size": (612, 792),
                "width": 2550,
                "height": 3300,
                "bits_per_color": 8,
                "bytes_per_line": 7650,
                "color_space": 19,
                "num_colors": 3,
                "num_copies": 0,
                "total_pages": 1,
                "page_size_name": "na_letter_8.5x11in",
            },
        )
        # 8 inches across inside the quarter-inch margins: 2400 pixels, so
        # 1200 tall, centered.
        self.assertEqual(page["image_box"], (75, 1050, 2475, 2250))
        rows = page["rows"]
        white = b"\xff" * 7650
        self.assertEqual((rows[0], rows[1049], rows[2250], rows[-1]), (white,) * 4)
        middle = rows[1650]
        self.assertEqual(middle[:75 * 3], b"\xff" * 225)
        self.assertEqual(middle[75 * 3 : 1275 * 3], b"\xff\x00\x00" * 1200)
        self.assertEqual(middle[1275 * 3 : 2475 * 3], b"\x00\x00\xff" * 1200)
        self.assertEqual(middle[2475 * 3 :], b"\xff" * 225)
        self.assertTrue(all(r == middle for r in rows[1050:2250]))

    def test_a_large_gray_image_is_scaled_down_onto_a4(self):
        rows = [bytes(((x // 100) % 2) * 255 for x in range(3000)) for _ in range(40)]
        image = raster.decode_png(png(3000, 40, 0, 8, rows, (2,)))
        [page] = read_pwg_raster(raster.pwg_raster(image, "iso_a4_210x297mm", 300))
        self.assertEqual((page["width"], page["height"], page["color_space"], page["num_colors"]), (2480, 3508, 18, 1))
        left, top, right, bottom = page["image_box"]
        self.assertEqual((left, right - left), (75, 2330))
        line = page["rows"][(top + bottom) // 2][left:right]
        self.assertEqual(len(line), 2330)
        stripes = [line[int((k + 0.5) * 2330 / 30)] for k in range(30)]  # the middle of each stripe
        self.assertEqual(stripes, [0, 255] * 15, "every 100-pixel stripe survives")

    def test_copies_are_pages_within_a_size_limit(self):
        image = raster.decode_png(png(2, 2, 0, 8, [bytes([0, 255]), bytes([255, 0])]))
        one = raster.pwg_raster(image, "na_letter_8.5x11in", 300)
        three = raster.pwg_raster(image, "na_letter_8.5x11in", 300, copies=3)
        self.assertEqual(len(three) - 4, 3 * (len(one) - 4))
        self.assertEqual([p["total_pages"] for p in read_pwg_raster(three)], [3, 3, 3])
        with self.assertRaises(raster.RasterTooLarge):
            raster.pwg_raster(image, "na_letter_8.5x11in", 300, copies=3, max_bytes=2 * (len(one) - 4))

    def test_media_sizes_come_from_their_names(self):
        self.assertEqual(raster.media_points("na_letter_8.5x11in"), (612.0, 792.0))
        self.assertEqual([round(v, 2) for v in raster.media_points("iso_a4_210x297mm")], [595.28, 841.89])
        with self.assertRaises(raster.ImageError):
            raster.media_points("custom_envelope")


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
        self.assertEqual([s.get("levelPercent") for s in supplies], [10, None, None, None, None])
        self.assertEqual(supplies[0], {"name": "K", "type": "TONER", "color": "#000000", "levelPercent": 10})
        self.assertEqual(supplies[4], {"name": "Waste", "type": "WASTE"}, "no color, no level")
        self.assertEqual(
            [worker.supply_type(k) for k in ("ink-cartridge", "opc", "ink-ribbon", "fuser", None)], ["INK", "DRUM", "RIBBON", "OTHER", "OTHER"]
        )
        self.assertEqual(
            worker.reasons(["toner-low-warning", "media-jam-error", "media-needed", "door-open-error", "fuser-over-temp-warning", "cover-open-report", "toner-low"]),
            ["MARKER_SUPPLY_LOW", "MEDIA_JAM", "MEDIA_EMPTY", "COVER_OPEN", "OTHER"],
        )
        self.assertEqual(
            worker.configuration(
                {
                    "document-format-supported": ["application/octet-stream", "image/jpeg", "image/pwg-raster", "application/pdf"],
                    "sides-supported": ["one-sided"],
                    "print-color-mode-supported": ["auto", "monochrome"],
                    "media-supported": ["na_letter_8.5x11in", "custom_min_76.2x127mm", "iso_a4_210x297mm", "na_letter_8.5x11in", "roll_max_8x100in_x"],
                }
            ),
            {
                "supportedDocumentTypes": ["image/jpeg", "image/png", "application/pdf"],
                "supportedSides": ["ONE_SIDED"],
                "supportedColorModes": ["MONOCHROME"],
                "supportedMedia": ["na_letter_8.5x11in", "iso_a4_210x297mm"],
            },
        )
        self.assertEqual(worker.configuration({"document-format-supported": ["application/postscript"]}), {}, "nothing it can send")

    def test_print_bodies_are_checked_before_anything_is_sent(self):
        worker = load_worker()
        jpeg = {"data": b64(JPEG), "mimeType": "image/jpeg"}
        request = worker.print_request({"document": jpeg, "title": "Trip\nphotos", "copies": 2, "sides": "TWO_SIDED_LONG_EDGE", "colorMode": "monochrome", "media": "iso_a4_210x297mm"})
        self.assertEqual(
            (request.data, request.mime_type, request.title, request.copies, request.sides, request.color_mode, request.media),
            (JPEG, "image/jpeg", "Trip photos", 2, "two-sided-long-edge", "monochrome", "iso_a4_210x297mm"),
        )
        self.assertEqual(worker.print_request({"document": jpeg}).title, "Port OS")
        bad = {
            "no document": ({}, "INVALID_PARAMS", None),
            "a url": ({"document": {"url": "https://example.com/a.jpg", "mimeType": "image/jpeg"}}, "UNSUPPORTED", "DOCUMENT_URL_UNSUPPORTED"),
            "not base64": ({"document": {"data": "%%%", "mimeType": "image/jpeg"}}, "INVALID_PARAMS", None),
            "too large": ({"document": {"data": b64(JPEG + bytes(worker.MAX_DOCUMENT_BYTES)), "mimeType": "image/jpeg"}}, "INVALID_PARAMS", "DOCUMENT_TOO_LARGE"),
            "mislabeled": ({"document": {"data": b64(b"%PDF-1.7"), "mimeType": "image/jpeg"}}, "INVALID_PARAMS", "INVALID_DOCUMENT"),
            "no type": ({"document": {"data": b64(JPEG)}}, "INVALID_PARAMS", None),
            "no copies": ({"document": jpeg, "copies": 0}, "INVALID_PARAMS", None),
            "too many copies": ({"document": jpeg, "copies": 100}, "INVALID_PARAMS", None),
            "copies as a flag": ({"document": jpeg, "copies": True}, "INVALID_PARAMS", None),
            "unknown sides": ({"document": jpeg, "sides": "both"}, "INVALID_PARAMS", None),
            "unknown color": ({"document": jpeg, "colorMode": "sepia"}, "INVALID_PARAMS", None),
            "media not a PWG name": ({"document": jpeg, "media": "A4 paper"}, "INVALID_PARAMS", None),
        }
        for what, (body, code, reason) in bad.items():
            with self.assertRaises(worker.RpcError, msg=what) as raised:
                worker.print_request(body)
            types = {worker.INVALID_PARAMS: "INVALID_PARAMS", worker.UNSUPPORTED: "UNSUPPORTED"}
            self.assertEqual((types.get(raised.exception.code), raised.exception.reason), (code, reason), what)

    def test_the_lowest_raster_resolution_from_300_dpi_is_used(self):
        worker = load_worker()
        self.assertEqual(worker.resolution({"pwg-raster-document-resolution-supported": [(600, 600, 3), (300, 300, 3)]}), 300)
        self.assertEqual(worker.resolution({"pwg-raster-document-resolution-supported": [(600, 600, 3)]}), 600)
        self.assertEqual(worker.resolution({"pwg-raster-document-resolution-supported": [(150, 150, 3)]}), 150)
        self.assertEqual(worker.resolution({"pwg-raster-document-resolution-supported": [(300, 600, 3)]}), None, "unequal resolutions are not drawn")
        self.assertIsNone(worker.resolution({}))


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

    def test_a_printer_becomes_a_read_only_route(self):
        printer = self.printer()
        w = self.started(printer)
        route = w.routes()[NATIVE]
        self.assertEqual(
            route["interfaces"],
            [
                {"name": PREFIX + "connectivity", "version": "1.0"},
                {
                    "name": PREFIX + "printer",
                    "version": "1.0",
                    "messages": ["get-job", "cancel-job"],
                    "configuration": {
                        "supportedDocumentTypes": ["image/jpeg", "image/png"],
                        "supportedSides": ["ONE_SIDED", "TWO_SIDED_LONG_EDGE", "TWO_SIDED_SHORT_EDGE"],
                        "supportedColorModes": ["COLOR", "MONOCHROME"],
                        "supportedMedia": ["na_letter_8.5x11in", "iso_a4_210x297mm"],
                    },
                },
            ],
        )
        self.assertEqual(route["displayName"], "Office Printer")
        self.assertEqual((route["manufacturer"], route["model"]), ("Acme", "LaserWriter 9000 series"))
        self.assertEqual(route["ontologicalTypes"], ["PRINTER"])
        self.assertEqual(route["availability"], "ready")
        self.assertEqual(
            route["attributes"],
            {
                "reachability": {"value": "OK"},
                "printer-state": {"value": "IDLE", "acceptingJobs": True, "reasons": []},
                "state-reasons": {"value": []},
                "state-message": {"value": ""},
                "location": {"value": "Second floor"},
                "supplies": {
                    "items": [
                        {"name": "Black Toner", "color": "#000000", "type": "TONER", "levelPercent": 80},
                        {"name": "Cyan Toner", "color": "#00FFFF", "type": "TONER", "levelPercent": 5},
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

    def test_unknown_levels_have_no_percentage(self):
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
            [(s["name"], s.get("levelPercent")) for s in attrs["supplies"]["items"]],
            [("Black", 10), ("Cyan", None), ("Magenta", None), ("Yellow", None), ("Drum", 11)],
        )
        self.assertEqual(attrs["supplies"]["items"][4], {"name": "Drum", "type": "DRUM", "levelPercent": 11})
        self.assertEqual(attrs["state-reasons"], {"value": ["toner-low-warning"]})
        self.assertEqual(
            (attrs["printer-state"], attrs["state-message"]),
            ({"value": "PROCESSING", "acceptingJobs": True, "reasons": ["MARKER_SUPPLY_LOW"]}, {"value": "Printing page 2"}),
        )

    def test_query_reads_the_printer_again(self):
        printer = self.printer()
        w = self.started(printer)
        reads = len(printer.requests)
        printer.state, printer.accepting = 5, False
        attrs = w.query(NATIVE)["result"]["attributes"]
        stopped = {"value": "STOPPED", "acceptingJobs": False, "reasons": []}
        self.assertEqual(attrs["printer-state"], stopped)
        self.assertEqual(len(printer.requests), reads + 1)
        published = w.notification("attributes/changed")["params"]
        self.assertEqual((published["nativeId"], published["attributes"]["printer-state"]), (NATIVE, stopped))

    def test_changes_are_published_while_polling(self):
        printer = self.printer()
        w = self.started(printer, poll_interval_ms=100)
        printer.state, printer.reasons = 4, ["media-empty-warning"]
        changed = w.notification("attributes/changed", lambda p: p["attributes"].get("printer-state", {}).get("value") == "PROCESSING")["params"]
        self.assertEqual((changed["nativeId"], changed["attributes"]["state-reasons"]), (NATIVE, {"value": ["media-empty-warning"]}))
        self.assertEqual(changed["attributes"]["printer-state"]["reasons"], ["MEDIA_EMPTY"])
        printer.markers = [("Black Toner", 3, 10, "#000000", "toner")]
        changed = w.notification("attributes/changed", lambda p: len(p["attributes"]["supplies"]["items"]) == 1)["params"]
        self.assertGreater(changed["revision"], 1)
        self.assertEqual(changed["attributes"]["supplies"]["items"][0]["levelPercent"], 3)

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

    def test_printing_is_off_unless_the_instance_allows_it(self):
        printer = self.printer()
        w = self.started(printer)
        self.assertEqual(w.routes()[NATIVE]["interfaces"][1]["messages"], ["get-job", "cancel-job"], "no print-document")
        self.assertEqual(error(dispatch(w, "print-document", {"document": {"data": b64(JPEG), "mimeType": "image/jpeg"}})), ("DENIED", "PRINTING_DISABLED"))
        for name in ("cancel-job", "get-job"):
            self.assertEqual(error(dispatch(w, name, {"jobId": "1"})), ("NOT_FOUND", "UNKNOWN_JOB"), "it sent no jobs")
        self.assertEqual(set(printer.operations()), {GET_PRINTER_ATTRIBUTES}, "nothing but reads reached the printer")
        for value in ("yes", 1):
            self.assertEqual(error(Worker(self).start({"hosts": [printer.uri], "allow_print": value}))[0], "INVALID_CONFIG")

    def test_a_jpeg_is_validated_then_printed_as_it_is_and_its_job_followed_and_canceled(self):
        printer = self.printer()
        w = self.started(printer, allow_print=True)
        self.assertNotIn("messages", w.routes()[NATIVE]["interfaces"][1], "all of the printer interface's messages")
        body = {"document": {"data": b64(JPEG), "mimeType": "image/jpeg"}, "title": "Boarding pass", "copies": 2, "sides": "TWO_SIDED_LONG_EDGE", "colorMode": "MONOCHROME"}
        reply = dispatch(w, "print-document", body)
        self.assertEqual(reply["result"]["outcome"], "completed", reply)
        response = reply["result"]["response"]
        self.assertEqual(response["header"], {"namespace": PREFIX + "printer", "name": "print-document-response", "version": "1.0"})
        self.assertEqual(response["body"], {"job": {"jobId": "101", "state": "PENDING"}})
        ops = printer.operations()
        self.assertEqual(ops[-3:], [GET_PRINTER_ATTRIBUTES, VALIDATE_JOB, PRINT_JOB], "read what it takes, check, then print once")
        [(fmt, attrs, document)] = printer.documents
        self.assertEqual((fmt, document), ("image/jpeg", JPEG))
        self.assertEqual((attrs["job-name"], integer(attrs["copies"][0]), attrs["sides"], attrs["print-color-mode"]), (["Boarding pass"], 2, ["two-sided-long-edge"], ["monochrome"]))
        self.assertNotIn("media", attrs, "a JPEG goes on the printer's default media")

        printer.jobs[101].update(state=5, pages=1)
        response = dispatch(w, "get-job", {"jobId": "101"})["result"]["response"]
        self.assertEqual(response["header"]["name"], "get-job-response")
        self.assertEqual(response["body"], {"job": {"jobId": "101", "state": "PROCESSING", "pagesCompleted": 1}})
        response = dispatch(w, "cancel-job", {"jobId": "101"})["result"]["response"]
        self.assertEqual((response["header"]["name"], response["body"]), ("cancel-job-response", {"job": {"jobId": "101", "state": "CANCELED", "pagesCompleted": 1}}))
        self.assertEqual(printer.jobs[101]["state"], 7)
        self.assertEqual(error(dispatch(w, "cancel-job", {"jobId": "101"})), ("CONFLICT", "IPP_STATUS_0404"), "already canceled")
        self.assertEqual(dispatch(w, "get-job", {"jobId": 101})["result"]["response"]["body"]["job"]["state"], "CANCELED", "a number works too")

        # Only its own jobs: another job on the printer is left alone.
        printer.jobs[7] = {"state": 3, "name": "someone else's", "pages": 0}
        before = len(printer.requests)
        for name in ("get-job", "cancel-job"):
            self.assertEqual(error(dispatch(w, name, {"jobId": 7})), ("NOT_FOUND", "UNKNOWN_JOB"), name)
        self.assertEqual(error(dispatch(w, "get-job", {"jobId": "x"}))[0], "INVALID_PARAMS")
        about_7 = [r for r in printer.requests[before:] if "job-id" in r[3] and integer(r[3]["job-id"][0]) == 7]
        self.assertEqual(about_7, [], "nothing was asked about job 7")
        self.assertEqual(printer.jobs[7]["state"], 3)

    def test_the_printer_is_watched_while_its_job_prints(self):
        printer = self.printer()
        w = self.started(printer, allow_print=True)  # no polling
        reply = dispatch(w, "print-document", {"document": {"data": b64(JPEG), "mimeType": "image/jpeg"}})
        self.assertIn("result", reply, reply)
        printer.state, printer.jobs[101]["state"] = 4, 5
        state = lambda value: lambda p: p["attributes"].get("printer-state", {}).get("value") == value  # noqa: E731
        w.notification("attributes/changed", state("PROCESSING"))
        printer.state, printer.jobs[101]["state"] = 3, 9
        w.notification("attributes/changed", state("IDLE"))
        self.assertIn(GET_JOB_ATTRIBUTES, printer.operations(), "it followed the job")

    def test_a_png_is_drawn_as_pwg_raster_on_the_default_media(self):
        printer = self.printer()
        w = self.started(printer, allow_print=True)
        image = png(4, 2, 2, 8, [b"\xff\x00\x00" * 4, b"\x00\x00\xff" * 4], (4,))
        reply = dispatch(w, "print-document", {"document": {"data": b64(image), "mimeType": "image/png"}})
        self.assertEqual(reply["result"]["response"]["body"]["job"]["jobId"], "101", reply)
        [(fmt, attrs, document)] = printer.documents
        self.assertEqual((fmt, attrs["media"]), ("image/pwg-raster", ["na_letter_8.5x11in"]))
        [page] = read_pwg_raster(document)
        self.assertEqual((page["resolution"], page["width"], page["color_space"], page["page_size_name"]), ((300, 300), 2550, 19, "na_letter_8.5x11in"))
        left, top, right, bottom = page["image_box"]
        self.assertEqual(page["rows"][top][left * 3 : left * 3 + 3], b"\xff\x00\x00")
        self.assertEqual(page["rows"][bottom - 1][left * 3 : left * 3 + 3], b"\x00\x00\xff")

        # In monochrome, on A4: a gray page.
        reply = dispatch(w, "print-document", {"document": {"data": b64(image), "mimeType": "image/png"}, "colorMode": "MONOCHROME", "media": "iso_a4_210x297mm"})
        self.assertIn("result", reply, reply)
        fmt, attrs, document = printer.documents[1]
        [page] = read_pwg_raster(document)
        self.assertEqual((attrs["media"], attrs["print-color-mode"], page["color_space"], page["width"]), (["iso_a4_210x297mm"], ["monochrome"], 18, 2480))

        # Copies are drawn as pages, each on its own sheet, because printers
        # may ignore the copies attribute of a raster job.
        reply = dispatch(w, "print-document", {"document": {"data": b64(image), "mimeType": "image/png"}, "copies": 3, "sides": "TWO_SIDED_LONG_EDGE"})
        self.assertIn("result", reply, reply)
        fmt, attrs, document = printer.documents[2]
        pages = read_pwg_raster(document)
        self.assertEqual(len(pages), 3)
        self.assertEqual([p["total_pages"] for p in pages], [3, 3, 3])
        self.assertTrue(all(p["rows"] == pages[0]["rows"] for p in pages))
        self.assertNotIn("copies", attrs)
        self.assertEqual(attrs["sides"], ["one-sided"])

    def test_what_the_printer_cannot_take_is_refused_before_printing(self):
        printer = self.printer()
        w = self.started(printer, allow_print=True)
        pdf = {"document": {"data": b64(b"%PDF-1.7\n"), "mimeType": "application/pdf"}}
        self.assertEqual(error(dispatch(w, "print-document", pdf)), ("INVALID_PARAMS", "UNSUPPORTED_DOCUMENT_FORMAT"))
        broken = {"document": {"data": b64(png(1, 1, 2, 8, [b"\x00" * 3], interlace=1)), "mimeType": "image/png"}}
        self.assertEqual(error(dispatch(w, "print-document", broken)), ("INVALID_PARAMS", "INVALID_DOCUMENT"))
        a3 = {"document": {"data": b64(JPEG), "mimeType": "image/jpeg"}, "media": "iso_a3_297x420mm"}
        self.assertEqual(error(dispatch(w, "print-document", a3)), ("INVALID_PARAMS", "IPP_STATUS_040B"), "Validate-Job refused it")
        self.assertNotIn(PRINT_JOB, printer.operations())
        # A printer without PWG raster takes no PNG.
        printer.formats = ["image/jpeg"]
        png_body = {"document": {"data": b64(png(1, 1, 2, 8, [b"\x00" * 3])), "mimeType": "image/png"}}
        self.assertEqual(error(dispatch(w, "print-document", png_body)), ("INVALID_PARAMS", "UNSUPPORTED_DOCUMENT_FORMAT"))
        self.assertEqual(printer.documents, [])

    def test_a_job_whose_answer_is_lost_has_an_unknown_outcome_and_is_not_sent_again(self):
        printer = self.printer()
        printer.drop_print = True
        w = self.started(printer, allow_print=True)
        reply = dispatch(w, "print-document", {"document": {"data": b64(JPEG), "mimeType": "image/jpeg"}})
        self.assertEqual(error(reply), ("OUTCOME_UNKNOWN", None))
        self.assertEqual(printer.operations().count(PRINT_JOB), 1)
        self.assertEqual(error(dispatch(w, "get-job", {"jobId": 101})), ("NOT_FOUND", "UNKNOWN_JOB"), "no job ID came back")

    def test_an_unreachable_printer_prints_nothing(self):
        printer = self.printer()
        w = self.started(printer, allow_print=True)
        printer.stop()
        reply = dispatch(w, "print-document", {"document": {"data": b64(JPEG), "mimeType": "image/jpeg"}})
        self.assertEqual(error(reply), ("UNAVAILABLE", "DEVICE_UNREACHABLE"))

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
