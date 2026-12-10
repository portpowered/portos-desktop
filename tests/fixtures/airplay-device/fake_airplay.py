"""A fake AirPlay receiver for the airplay plugin tests: an HTTP server on a
loopback port that answers ``GET /info`` with a binary property list (or
refuses it with 403, as a Mac or a password-protected receiver does), and a
fake mDNS responder for ``_airplay._tcp.local``.

Its DNS encoding is written independently of the plugin's, so a bug in one
is not mirrored in the other. Every name and ID here is made up.
"""

import plistlib
import socket
import socketserver
import struct
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Dict, List, Optional, Tuple


class _Server(ThreadingHTTPServer):
    def server_bind(self) -> None:
        # HTTPServer.server_bind looks up the address's host name with
        # socket.getfqdn, a reverse DNS lookup that can take half a minute
        # per process where the resolver is slow (macOS CI runners). Nothing
        # here uses the name.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


class FakeAirPlay:
    """One receiver. ``info`` is what ``/info`` says; ``requests`` records
    every request as (method, path)."""

    def __init__(self, info: Optional[Dict[str, Any]] = None, refuse: bool = False, body: Optional[bytes] = None) -> None:
        self.info = info if info is not None else {}
        self.refuse = refuse  # answer /info with 403
        self.body = body  # answer /info with these bytes instead
        self.requests: List[Tuple[str, str]] = []
        self.lock = threading.Lock()
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802 - http.server's name
                fake._record("GET", self.path)
                if self.path != "/info":
                    self.send_error(404)
                elif fake.refuse:
                    self.send_error(403)
                else:
                    data = fake.body if fake.body is not None else plistlib.dumps(fake.info, fmt=plistlib.FMT_BINARY)
                    self.send_response(200)
                    self.send_header("Content-Type", "application/x-apple-binary-plist")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)

            def do_POST(self) -> None:  # noqa: N802
                fake._record("POST", self.path)
                self.send_error(403)

            def log_message(self, *args: Any) -> None:
                pass

        self.server = _Server(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        self.stopped = False

    def _record(self, method: str, path: str) -> None:
        with self.lock:
            self.requests.append((method, path))

    @property
    def port(self) -> int:
        return self.server.server_address[1]

    def start(self) -> "FakeAirPlay":
        self.thread.start()
        return self

    def stop(self) -> None:
        if self.stopped:
            return
        self.stopped = True
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(5)


def mdns_reply(query_id: int, receivers: List[Dict[str, Any]], parts: str = "all") -> bytes:
    """A reply naming ``receivers``, each ``{"name", "address", "port",
    "txt": {key: value}}``. ``parts`` is ``"all"``, ``"ptr"`` (the PTR
    records only) or ``"rest"`` (SRV, TXT and A only), to split a reply
    across packets the way some responders do."""

    def name(text: str) -> bytes:
        return b"".join(bytes([len(label.encode())]) + label.encode() for label in text.split(".")) + b"\x00"

    def label(text: str) -> bytes:
        raw = text.encode()
        return bytes([len(raw)]) + raw

    def record(owner: bytes, rtype: int, data: bytes) -> bytes:
        return owner + struct.pack("!HHIH", rtype, 0x8001, 4500, len(data)) + data

    service = b"\xc0\x0c"  # Pointer to the echoed question's name.
    answers, extra = [], []
    for i, r in enumerate(receivers):
        # The instance name is one label, dots and all.
        instance = label(r["name"]) + service
        answers.append(record(service, 12, instance))
        target = name(f"receiver-{i}.local")
        extra.append(record(instance, 33, struct.pack("!HHH", 0, 0, r["port"]) + target))
        extra.append(record(instance, 16, b"".join(label(f"{k}={v}") for k, v in r.get("txt", {}).items()) or b"\x00"))
        extra.append(record(target, 1, socket.inet_aton(r["address"])))
    if parts == "ptr":
        extra = []
    elif parts == "rest":
        answers = []
    header = struct.pack("!HHHHHH", query_id, 0x8400, 1, len(answers), 0, len(extra))
    question = name("_airplay._tcp.local") + struct.pack("!HH", 12, 1)
    return header + question + b"".join(answers) + b"".join(extra)


class FakeResponder:
    """Answers AirPlay PTR queries on a loopback UDP port with a unicast
    reply, plus one junk packet and a duplicate reply, which a client must
    ignore or merge. With ``split``, each reply comes as two packets: the
    PTR records, then the rest."""

    def __init__(self, receivers: List[Dict[str, Any]], ignore: int = 0, split: bool = False) -> None:
        self.receivers = receivers
        self.ignore = ignore  # queries to drop first, as if lost on the air
        self.split = split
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
        if self.stopped:
            return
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
                continue  # Windows: an earlier reply's client had gone.
            except OSError:
                return
            if self.stopped:
                return
            self.queries += 1
            if self.queries <= self.ignore or len(packet) < 12:
                continue
            (query_id,) = struct.unpack("!H", packet[:2])
            replies = [mdns_reply(query_id, self.receivers, "ptr"), mdns_reply(query_id, self.receivers, "rest")] if self.split else [mdns_reply(query_id, self.receivers)] * 2
            try:
                self.sock.sendto(b"\x00junk", client)
                for reply in replies:
                    self.sock.sendto(reply, client)
            except OSError:  # Stopped meanwhile, or the client went away.
                if self.stopped:
                    return
