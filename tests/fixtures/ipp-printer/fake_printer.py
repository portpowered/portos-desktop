"""A fake IPP printer for the ipp-printer plugin tests: an IPP-over-HTTP
server on a loopback port that answers Get-Printer-Attributes (and refuses
every other operation), and a fake mDNS responder for ``_ipp._tcp.local``.

Its IPP encoding and decoding are written independently of the plugin's,
so a bug in one is not mirrored in the other. Every answer also carries
attributes the plugin must skip safely: a collection, an octetString, a
dateTime and a value tag no standard defines.

The names, addresses and UUIDs here are made up.
"""

import http.server
import socket
import struct
import threading
from typing import Any, Dict, List, Optional, Tuple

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
    return operation, request_id, attrs


class _Server(http.server.ThreadingHTTPServer):
    daemon_threads = False  # server_close waits for every request thread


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
        self.status = 0x0000  # the IPP status to answer with
        self.http_status = 200
        self.requests: List[Tuple[str, str, int, Dict[str, List[Any]]]] = []
        printer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self) -> None:  # noqa: N802 - http.server's name
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
                reply, code = printer._answer(self.path, self.headers.get("Content-Type", ""), body)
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
                operation, request_id, attrs = parse_request(body)
            except (IndexError, KeyError, struct.error, UnicodeDecodeError):
                return b"", 400
            self.requests.append((path, content_type, operation, attrs))
            if path != self.path:
                return b"", 404
            if self.http_status != 200:
                return b"", self.http_status
            status = self.status if operation == GET_PRINTER_ATTRIBUTES else 0x0501  # operation-not-supported
            return self.response(request_id, status), 200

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

    @property
    def address(self) -> Tuple[str, int]:
        return self.sock.getsockname()

    def start(self) -> "FakeResponder":
        self.thread.start()
        return self

    def stop(self) -> None:
        self.sock.close()
        self.thread.join(5)

    def _serve(self) -> None:
        while True:
            try:
                packet, client = self.sock.recvfrom(9000)
            except ConnectionResetError:
                continue  # Windows: an earlier reply's port was closed.
            except OSError:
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
