"""A fake IPP printer for the ipp-printer plugin tests: an IPP-over-HTTP
server on a loopback port that answers Get-Printer-Attributes,
Validate-Job, Print-Job, Get-Job-Attributes and Cancel-Job (and refuses
every other operation), and a fake mDNS responder for ``_ipp._tcp.local``.
It prints nothing: a job's document is kept in ``documents``.

Its IPP encoding and decoding are written independently of the plugin's,
so a bug in one is not mirrored in the other. Every answer also carries
attributes the plugin must skip safely: a collection, an octetString, a
dateTime and a value tag no standard defines.

The names, addresses and UUIDs here are made up.
"""

import http.server
import socket
import socketserver
import struct
import threading
from typing import Any, Dict, List, Optional, Tuple

PRINT_JOB = 0x0002
VALIDATE_JOB = 0x0004
CANCEL_JOB = 0x0008
GET_JOB_ATTRIBUTES = 0x0009
GET_PRINTER_ATTRIBUTES = 0x000B
UUID = "urn:uuid:2c1a4f9e-0b7d-4e33-9a51-6d2f0c8e7b10"


def _attr(tag: int, name: str, values: List[bytes]) -> bytes:
    out = b""
    for i, raw in enumerate(values):
        n = name.encode() if i == 0 else b""
        out += bytes([tag]) + struct.pack(">H", len(n)) + n + struct.pack(">H", len(raw)) + raw
    return out


def _int(v: int) -> bytes:
    return struct.pack(">i", v)


def _text(*values: str) -> List[bytes]:
    return [v.encode() for v in values]


def parse_request(data: bytes) -> Tuple[int, int, Dict[str, List[Any]]]:
    """(operation, request ID, {name: [values]}) of an IPP request, with
    string values decoded and others raw."""
    return split_request(data)[:3]


def split_request(data: bytes) -> Tuple[int, int, Dict[str, List[Any]], bytes]:
    """parse_request's answer and the document that follows the request."""
    operation, request_id = struct.unpack(">HI", data[2:8])
    i, attrs, last = 8, {}, None
    while data[i] != 0x03:
        tag = data[i]
        i += 1
        if tag < 0x10:
            continue
        (n,) = struct.unpack(">H", data[i : i + 2])
        name = data[i + 2 : i + 2 + n].decode()
        i += 2 + n
        (m,) = struct.unpack(">H", data[i : i + 2])
        raw = data[i + 2 : i + 2 + m]
        i += 2 + m
        value = raw.decode() if 0x40 <= tag < 0x60 else raw
        if name:
            last = name
            attrs[name] = [value]
        else:
            attrs[last].append(value)
    return operation, request_id, attrs, data[i + 1 :]


def integer(raw: bytes) -> int:
    return struct.unpack(">i", raw)[0]


class _Server(http.server.ThreadingHTTPServer):
    daemon_threads = False  # server_close waits for every request thread

    def server_bind(self) -> None:
        # HTTPServer.server_bind looks up the address's host name with
        # socket.getfqdn, a reverse DNS lookup that can take half a minute
        # per process where the resolver is slow (macOS CI runners). Nothing
        # here uses the name.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


class FakePrinter:
    """One printer. Its fields are what it reports; ``requests`` records
    each request as (HTTP path, Content-Type, operation, attributes)."""

    def __init__(self, name: str = "Office Printer", path: str = "/ipp/print") -> None:
        self.lock = threading.Lock()
        self.path = path
        self.name: Optional[str] = name
        self.make_and_model: Optional[str] = "Acme LaserWriter 9000 series"
        self.uuid: Optional[str] = UUID
        self.location = "Second floor"
        self.state = 3  # idle
        self.reasons = ["none"]
        self.message = ""
        self.accepting = True
        # (name, level, low level, color, type)
        self.markers: List[Tuple[str, int, int, str, str]] = [
            ("Black Toner", 80, 10, "#000000", "toner"),
            ("Cyan Toner", 5, 10, "#00FFFF", "toner"),
        ]
        self.status = 0x0000  # the IPP status to answer Get-Printer-Attributes with
        self.http_status = 200
        self.requests: List[Tuple[str, str, int, Dict[str, List[Any]]]] = []
        # What it can print.
        self.formats = ["application/octet-stream", "image/jpeg", "image/pwg-raster", "image/urf"]
        self.media_default = "na_letter_8.5x11in"
        self.media = ["na_letter_8.5x11in", "iso_a4_210x297mm"]
        self.sides = ["one-sided", "two-sided-long-edge", "two-sided-short-edge"]
        self.color_modes = ["auto", "color", "monochrome"]
        self.resolutions = [(300, 300, 3), (600, 600, 3)]
        self.raster_types = ["sgray_8", "srgb_8"]
        # Its jobs: {job-id: {"state", "name", "pages"}}; Print-Job's
        # documents as (document-format, job attributes, document).
        self.jobs: Dict[int, Dict[str, Any]] = {}
        self.documents: List[Tuple[str, Dict[str, List[Any]], bytes]] = []
        self.drop_print = False  # take a Print-Job, then close without answering
        self.next_job_id = 101
        printer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self) -> None:  # noqa: N802 - http.server's name
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                reply, code = printer._answer(self.path, self.headers.get("Content-Type", ""), body)
                if code == 0:  # drop the connection
                    self.close_connection = True
                    return
                self.send_response(code)
                self.send_header("Content-Type", "application/ipp")
                self.send_header("Content-Length", str(len(reply)))
                self.end_headers()
                self.wfile.write(reply)

            def log_message(self, *args: Any) -> None:
                pass

        self.server = _Server(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return self.server.server_address[1]

    @property
    def host(self) -> str:
        return f"127.0.0.1:{self.port}"

    @property
    def uri(self) -> str:
        return f"ipp://127.0.0.1:{self.port}{self.path}"

    def start(self) -> "FakePrinter":
        self.thread.start()
        return self

    def stop(self) -> None:
        if self.thread.is_alive():
            self.server.shutdown()
            self.thread.join(5)
        self.server.server_close()

    def operations(self) -> List[int]:
        with self.lock:
            return [op for _, _, op, _ in self.requests]

    def _answer(self, path: str, content_type: str, body: bytes) -> Tuple[bytes, int]:
        with self.lock:
            try:
                operation, request_id, attrs, document = split_request(body)
            except (IndexError, KeyError, struct.error, UnicodeDecodeError):
                return b"", 400
            self.requests.append((path, content_type, operation, attrs))
            if path != self.path:
                return b"", 404
            if self.http_status != 200:
                return b"", self.http_status
            if operation == GET_PRINTER_ATTRIBUTES:
                return self.response(request_id, self.status), 200
            if operation in (VALIDATE_JOB, PRINT_JOB):
                status, unsupported = self._check_job(attrs)
                if status or operation == VALIDATE_JOB:
                    return self._job_answer(request_id, status, None, unsupported), 200
                job_id = self.next_job_id
                self.next_job_id += 1
                self.jobs[job_id] = {"state": 3, "name": attrs.get("job-name", [""])[0], "pages": 0}
                self.documents.append((attrs["document-format"][0], attrs, document))
                if self.drop_print:
                    return b"", 0
                return self._job_answer(request_id, 0, job_id), 200
            if operation in (GET_JOB_ATTRIBUTES, CANCEL_JOB):
                job_id = integer(attrs["job-id"][0])
                job = self.jobs.get(job_id)
                if job is None:
                    return self._job_answer(request_id, 0x0406), 200  # not-found
                if operation == CANCEL_JOB:
                    if job["state"] >= 7:
                        return self._job_answer(request_id, 0x0404), 200  # not-possible: already finished
                    job["state"] = 7
                    return self._job_answer(request_id, 0), 200
                return self._job_answer(request_id, 0, job_id, full=True), 200
            return self._job_answer(request_id, 0x0501), 200  # operation-not-supported

    def _check_job(self, attrs: Dict[str, List[Any]]) -> Tuple[int, List[Tuple[int, str, bytes]]]:
        """(status, unsupported attributes) for a Validate-Job or Print-Job."""
        if attrs.get("document-format", [""])[0] not in self.formats:
            return 0x040A, []  # document-format-not-supported
        unsupported = []
        for name, allowed in (("sides", self.sides), ("print-color-mode", self.color_modes), ("media", self.media)):
            if name in attrs and attrs[name][0] not in allowed:
                unsupported.append((0x44, name, attrs[name][0].encode()))
        if "copies" in attrs and not 1 <= integer(attrs["copies"][0]) <= 99:
            unsupported.append((0x21, "copies", attrs["copies"][0]))
        if unsupported:
            return 0x040B, unsupported
        if "copies" in attrs and attrs["document-format"][0] == "image/pwg-raster":
            # Like many printers, it would ignore copies of a raster job.
            return 0x0001, [(0x21, "copies", attrs["copies"][0])]
        return 0, []

    def _job_answer(self, request_id: int, status: int, job_id: Optional[int] = None, unsupported: Optional[List[Tuple[int, str, bytes]]] = None, full: bool = False) -> bytes:
        out = struct.pack(">BBHI", 1, 1, status, request_id)
        out += b"\x01" + _attr(0x47, "attributes-charset", _text("utf-8")) + _attr(0x48, "attributes-natural-language", _text("en"))
        if unsupported:
            out += b"\x05" + b"".join(_attr(tag, name, [raw]) for tag, name, raw in unsupported)
        if job_id is not None:
            job = self.jobs[job_id]
            out += b"\x02" + _attr(0x21, "job-id", [_int(job_id)])
            out += _attr(0x45, "job-uri", _text(f"{self.uri}/job/{job_id}"))
            out += _attr(0x23, "job-state", [_int(job["state"])])
            out += _attr(0x44, "job-state-reasons", _text("job-printing" if job["state"] == 5 else "none"))
            if full:
                out += _attr(0x42, "job-name", _text(job["name"]))
                out += _attr(0x21, "job-impressions-completed", [_int(job["pages"])])
        return out + b"\x03"

    def response(self, request_id: int, status: int = 0x0000) -> bytes:
        """The full answer, as the printer encodes it."""
        out = struct.pack(">BBHI", 1, 1, status, request_id)
        out += b"\x01" + _attr(0x47, "attributes-charset", _text("utf-8")) + _attr(0x48, "attributes-natural-language", _text("en"))
        if status >= 0x0100:
            out += _attr(0x41, "status-message", _text("refused by the fake printer"))
            return out + b"\x03"
        out += b"\x04"
        if self.name is not None:
            # nameWithLanguage: language, then the name.
            raw = struct.pack(">H", 5) + b"en-us" + struct.pack(">H", len(self.name.encode())) + self.name.encode()
            out += _attr(0x36, "printer-name", [raw])
        if self.make_and_model is not None:
            out += _attr(0x41, "printer-make-and-model", _text(self.make_and_model))
        out += _attr(0x23, "printer-state", [_int(self.state)])
        out += _attr(0x44, "printer-state-reasons", _text(*self.reasons))
        out += _attr(0x41, "printer-state-message", _text(self.message))
        if self.uuid is not None:
            out += _attr(0x45, "printer-uuid", _text(self.uuid))
        out += _attr(0x41, "printer-location", _text(self.location))
        out += _attr(0x22, "printer-is-accepting-jobs", [b"\x01" if self.accepting else b"\x00"])
        # What it can print.
        out += _attr(0x49, "document-format-supported", _text(*self.formats))
        out += _attr(0x44, "media-default", _text(self.media_default))
        out += _attr(0x44, "media-supported", _text(*self.media))
        out += _attr(0x44, "sides-supported", _text(*self.sides))
        out += _attr(0x44, "print-color-mode-supported", _text(*self.color_modes))
        out += _attr(0x33, "copies-supported", [struct.pack(">ii", 1, 99)])
        if self.resolutions:
            out += _attr(0x32, "pwg-raster-document-resolution-supported", [struct.pack(">iib", *r) for r in self.resolutions])
        out += _attr(0x44, "pwg-raster-document-type-supported", _text(*self.raster_types))
        # Things the plugin did not ask for and must skip: a collection with
        # a nested collection, an octetString, a dateTime, an unknown tag.
        out += _attr(0x34, "media-col-default", [b""])
        out += _attr(0x4A, "", _text("media-size"))
        out += _attr(0x34, "", [b""])
        out += _attr(0x4A, "", _text("x-dimension")) + _attr(0x21, "", [_int(21000)])
        out += _attr(0x37, "", [b""])
        out += _attr(0x4A, "", _text("media-type")) + _attr(0x44, "", _text("stationery"))
        out += _attr(0x37, "", [b""])
        out += _attr(0x30, "printer-firmware-version", [b"\x01\x02\x03"])
        out += _attr(0x31, "printer-current-time", [b"\x07\xea\x0c\x03\x0a\x00\x00\x00+\x00\x00"])
        out += _attr(0x5F, "x-vendor-thing", [b"\xff\x00\xfe"])
        out += _attr(0x44, "x-vendor-list", _text("a", "b"))
        # The supplies, each a multi-valued attribute.
        if self.markers:
            out += _attr(0x42, "marker-names", _text(*(m[0] for m in self.markers)))
            out += _attr(0x21, "marker-levels", [_int(m[1]) for m in self.markers])
            out += _attr(0x21, "marker-low-levels", [_int(m[2]) for m in self.markers])
            out += _attr(0x42, "marker-colors", _text(*(m[3] for m in self.markers)))
            out += _attr(0x44, "marker-types", _text(*(m[4] for m in self.markers)))
        return out + b"\x03"


def read_pwg_raster(data: bytes) -> List[Dict[str, Any]]:
    """The pages of a PWG raster document (PWG 5102.4), read the way a
    printer reads them: each page's header fields and its rows of pixels
    (one bytes per row). Written apart from the plugin's encoder."""
    if data[:4] != b"RaS2":
        raise ValueError("no RaS2 sync word")
    pages, i = [], 4
    while i < len(data):
        h = data[i : i + 1796]
        i += 1796

        def u32(offset: int) -> int:
            return struct.unpack(">I", h[offset : offset + 4])[0]

        def cstr(offset: int) -> str:
            return h[offset : offset + 64].split(b"\x00")[0].decode()

        width, height, bpp = u32(372), u32(376), u32(388) // 8
        page = {
            "media_class": cstr(0),
            "resolution": (u32(276), u32(280)),
            "page_size": (u32(352), u32(356)),
            "width": width,
            "height": height,
            "bits_per_color": u32(384),
            "bytes_per_line": u32(392),
            "color_space": u32(400),
            "num_colors": u32(420),
            "num_copies": u32(340),
            "total_pages": u32(452),
            "image_box": tuple(u32(464 + 4 * k) for k in range(4)),
            "page_size_name": cstr(1732),
        }
        rows: List[bytes] = []
        while len(rows) < height:
            repeat = data[i] + 1
            i += 1
            line = bytearray()
            while len(line) < width * bpp:
                count = data[i]
                i += 1
                if count == 128:
                    line += b"\xff" * (width * bpp - len(line))
                elif count > 128:
                    n = 257 - count
                    line += data[i : i + n * bpp]
                    i += n * bpp
                else:
                    line += data[i : i + bpp] * (count + 1)
                    i += bpp
            if len(line) != width * bpp:
                raise ValueError(f"a line of {len(line)} bytes, not {width * bpp}")
            rows.extend([bytes(line)] * repeat)
        if len(rows) != height:
            raise ValueError("more lines than the page has")
        page["rows"] = rows
        pages.append(page)
    return pages


def mdns_reply(query_id: int, printers: List[Dict[str, Any]]) -> bytes:
    """``printers``: {"instance", "address", "port", "host" and "txt"
    (a list of "key=value" strings)}."""

    def name(text: str) -> bytes:
        return b"".join(bytes([len(label)]) + label.encode() for label in text.split(".")) + b"\x00"

    def label(text: str) -> bytes:
        raw = text.encode()
        return bytes([len(raw)]) + raw

    def record(owner: bytes, rtype: int, data: bytes) -> bytes:
        return owner + struct.pack("!HHIH", rtype, 0x8001, 120, len(data)) + data

    service = b"\xc0\x0c"  # Pointer to the echoed question's name.
    answers, extra = [], []
    for p in printers:
        instance = label(p["instance"]) + service
        answers.append(record(service, 12, instance))
        target = name(f"{p['host']}.local")
        extra.append(record(instance, 33, struct.pack("!HHH", 0, 0, p["port"]) + target))
        extra.append(record(instance, 16, b"".join(label(t) for t in p["txt"]) or b"\x00"))
        extra.append(record(target, 1, socket.inet_aton(p["address"])))
    # A record for another service, which the client must ignore.
    answers.append(record(name("_http._tcp.local"), 12, label("Some web server") + name("_http._tcp.local")))
    header = struct.pack("!HHHHHH", query_id, 0x8400, 1, len(answers), 0, len(extra))
    question = name("_ipp._tcp.local") + struct.pack("!HH", 12, 1)
    return header + question + b"".join(answers) + b"".join(extra)


def printer_answer(instance: str, port: int, uuid: str = "", rp: Optional[str] = "ipp/print", address: str = "127.0.0.1", host: str = "", ty: str = "Acme LaserWriter 9000 series", note: str = "") -> Dict[str, Any]:
    txt = ["txtvers=1", "qtotal=1"] + ([f"rp={rp}"] if rp is not None else []) + [f"ty={ty}", "pdl=application/pdf,image/urf"]
    if uuid:
        txt.append(f"UUID={uuid}")
    if note:
        txt.append(f"note={note}")
    return {"instance": instance, "address": address, "port": port, "host": host or f"printer-{port}", "txt": txt}


class FakeResponder:
    """Answers IPP PTR queries on a loopback UDP port with a unicast reply,
    plus one junk packet and a duplicate reply, which a client must ignore
    or merge. ``printers`` may be replaced while it runs."""

    def __init__(self, printers: List[Dict[str, Any]], ignore: int = 0) -> None:
        self.printers = printers
        self.ignore = ignore  # queries to drop first, as if lost on the air
        self.queries = 0
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", 0))
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.stopped = False

    @property
    def address(self) -> Tuple[str, int]:
        return self.sock.getsockname()

    def start(self) -> "FakeResponder":
        self.thread.start()
        return self

    def stop(self) -> None:
        # On Linux, closing the socket does not wake a thread blocked in
        # recvfrom(), and stop() would wait out the whole join timeout. An
        # empty datagram to itself wakes it on every system.
        self.stopped = True
        try:
            self.sock.sendto(b"", self.address)
        except OSError:
            pass
        self.thread.join(5)
        self.sock.close()

    def _serve(self) -> None:
        while True:
            try:
                packet, client = self.sock.recvfrom(9000)
            except ConnectionResetError:
                continue  # Windows: an earlier reply's port was closed.
            except OSError:
                return
            if self.stopped:
                return
            self.queries += 1
            if self.queries <= self.ignore:
                continue
            (query_id,) = struct.unpack("!H", packet[:2])
            try:
                self.sock.sendto(b"\x00junk", client)
                if self.printers:
                    for _ in range(2):
                        self.sock.sendto(mdns_reply(query_id, self.printers), client)
            except OSError:  # Stopped meanwhile.
                return
