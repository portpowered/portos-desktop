"""A fake Roku device for the roku plugin tests: an HTTP server on a
loopback port that speaks enough of Roku's External Control Protocol (ECP)
for the plugin (device-info, apps, active-app, media-player, keypress and
launch), and a fake SSDP responder for ``ST: roku:ecp``.

Its XML is written by hand, independently of the plugin's parsing, so a bug
in one is not mirrored in the other.
"""

import socket
import socketserver
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Dict, List, Optional, Tuple
from xml.sax.saxutils import escape, quoteattr

APPS = [("12", "Netflix", "appl"), ("837", "YouTube", "appl"), ("tvinput.hdmi1", "HDMI 1", "tvin")]


class _Server(ThreadingHTTPServer):
    def server_bind(self) -> None:
        # HTTPServer.server_bind looks up the address's host name with
        # socket.getfqdn, a reverse DNS lookup that can take half a minute
        # per process where the resolver is slow (macOS CI runners). Nothing
        # here uses the name.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


class FakeRoku:
    """One device. Its fields are what it reports; ``posts`` records every
    POST path it acted on, in order.

    ``limited``: answer 403 to every POST, as with "Control by mobile apps"
    set to Limited. ``drop_after``: answer that many more POSTs, then act on
    the next one but close the connection without a reply.
    """

    def __init__(
        self,
        serial: str = "X00400ABCDEF",
        name: str = "Living Room TV",
        model: str = "TCL Roku TV",
        vendor: str = "TCL",
        is_tv: bool = True,
        power_mode: str = "PowerOn",
        active: Optional[str] = None,
        media: str = "none",
        volume: int = 10,
    ) -> None:
        self.serial = serial
        self.name = name
        self.model = model
        self.vendor = vendor
        self.is_tv = is_tv
        self.power_mode = power_mode
        self.apps = list(APPS if is_tv else APPS[:2])
        self.active = active
        self.media = media
        self.volume = volume
        self.limited = False
        self.drop_after: Optional[int] = None
        self.posts: List[str] = []
        self.lock = threading.Lock()
        fake = self

        class Handler(BaseHTTPRequestHandler):
            timeout = 5

            def log_message(self, *args: object) -> None:
                pass

            def do_GET(self) -> None:  # noqa: N802 - http.server's name
                with fake.lock:
                    body = fake.query(self.path)
                self.reply(200 if body is not None else 404, body or "")

            def do_POST(self) -> None:  # noqa: N802
                self.rfile.read(int(self.headers.get("Content-Length") or 0))
                with fake.lock:
                    if fake.limited:
                        status = 403
                    else:
                        status = fake.act(self.path)
                    drop = status == 200 and fake.drop_after is not None and fake.drop_after <= 0
                    if fake.drop_after is not None and status == 200:
                        fake.drop_after = None if drop else fake.drop_after - 1
                if drop:
                    self.close_connection = True
                    return  # Acted on it, but the answer is lost.
                self.reply(status, "")

            def reply(self, status: int, body: str) -> None:
                raw = body.encode()
                self.send_response(status)
                self.send_header("Content-Type", "text/xml; charset=utf-8")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

        self.server = _Server(("127.0.0.1", 0), Handler)
        # Join the request threads on close, so none outlives the test.
        self.server.daemon_threads = False
        self.server.block_on_close = True
        self.thread = threading.Thread(target=self.server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        self.running = False

    @property
    def port(self) -> int:
        return int(self.server.server_address[1])

    @property
    def host(self) -> str:
        return f"127.0.0.1:{self.port}"

    def start(self) -> "FakeRoku":
        self.thread.start()
        self.running = True
        return self

    def stop(self) -> None:
        """Stops answering; the port then refuses connections."""
        if self.running:
            self.running = False
            self.server.shutdown()
            self.thread.join(5)
        self.server.server_close()

    def keys(self) -> List[str]:
        return [p[len("/keypress/") :] for p in self.posts if p.startswith("/keypress/")]

    def query(self, path: str) -> Optional[str]:
        if path == "/query/device-info":
            fields = [
                ("udn", f"29600012-0000-1000-8000-{self.serial.lower()}"),
                ("serial-number", self.serial),
                ("device-id", "S00000000000"),
                ("wifi-mac", "00:0d:4b:00:00:01"),
                ("ethernet-mac", "00:0d:4b:00:00:02"),
                ("vendor-name", self.vendor),
                ("model-name", self.model),
                ("model-number", "7000X"),
                ("friendly-device-name", f"{self.vendor} {self.model}"),
                ("user-device-name", self.name),
                ("is-tv", "true" if self.is_tv else "false"),
                ("is-stick", "false"),
                ("power-mode", self.power_mode),
                ("supports-suspend", "true" if self.is_tv else "false"),
            ]
            items = "".join(f"\t<{k}>{escape(v)}</{k}>\n" for k, v in fields)
            return f'<?xml version="1.0" encoding="UTF-8" ?>\n<device-info>\n{items}</device-info>\n'
        if path == "/query/apps":
            items = "".join(f'\t<app id={quoteattr(i)} type={quoteattr(t)} version="1.0.0">{escape(n)}</app>\n' for i, n, t in self.apps)
            return f'<?xml version="1.0" encoding="UTF-8" ?>\n<apps>\n{items}</apps>\n'
        if path == "/query/active-app":
            app = next((a for a in self.apps if a[0] == self.active), None)
            inner = f'<app id={quoteattr(app[0])} type={quoteattr(app[2])} version="1.0.0">{escape(app[1])}</app>' if app else "<app>Roku</app>"
            return f'<?xml version="1.0" encoding="UTF-8" ?>\n<active-app>\n\t{inner}\n</active-app>\n'
        if path == "/query/media-player":
            app = next((a for a in self.apps if a[0] == self.active), None)
            inner = ""
            if app is not None and self.media in ("play", "pause", "buffer"):
                inner = f'<plugin bandwidth="10000000 bps" id={quoteattr(app[0])} name={quoteattr(app[1])}/><position>12500 ms</position><is_live>false</is_live>'
            return f'<?xml version="1.0" encoding="UTF-8" ?>\n<player error="false" state="{self.media}">{inner}</player>\n'
        return None

    def act(self, path: str) -> int:
        parts = urllib.parse.urlsplit(path)
        if parts.path.startswith("/launch/"):
            app_id = urllib.parse.unquote(parts.path[len("/launch/") :])
            if app_id not in [a[0] for a in self.apps]:
                return 404
            self.active, self.media = app_id, "none"
        elif parts.path.startswith("/keypress/"):
            key = parts.path[len("/keypress/") :]
            if key == "Play" and self.media in ("play", "buffer"):
                self.media = "pause"
            elif key == "Play" and self.media == "pause":
                self.media = "play"
            elif key == "Home":
                self.active, self.media = None, "close"
            elif key == "VolumeUp":
                self.volume = min(100, self.volume + 1)
            elif key == "VolumeDown":
                self.volume = max(0, self.volume - 1)
            elif key == "PowerOn":
                self.power_mode = "PowerOn"
            elif key == "PowerOff":
                self.power_mode = "DisplayOff"
            elif key not in ("Rev", "Fwd"):
                return 400
        else:
            return 404
        self.posts.append(path)
        return 200


def ssdp_reply(serial: str, location: str, st: str = "roku:ecp") -> bytes:
    return (
        "HTTP/1.1 200 OK\r\n"
        "Cache-Control: max-age=3600\r\n"
        f"ST: {st}\r\n"
        f"USN: uuid:roku:ecp:{serial}\r\n"
        "Ext: \r\n"
        "Server: Roku/12.5.0 UPnP/1.0 Roku/12.5.0\r\n"
        f"LOCATION: {location}\r\n"
        "device-group.roku.com: 46F5CCE5B9C6A0B5\r\n"
        "\r\n"
    ).encode()


class FakeSsdp:
    """Answers ``roku:ecp`` searches on a loopback UDP port with a unicast
    reply per device, plus a junk packet, an answer for another search
    target, an answer pointing at another host, and a duplicate of each
    reply, which a client must ignore or merge."""

    def __init__(self, devices: List[Tuple[str, int]], ignore: int = 0) -> None:
        self.devices = devices  # (serial, ECP port on 127.0.0.1)
        self.ignore = ignore  # searches to drop first, as if lost on the air
        self.queries = 0
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", 0))
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.stopped = False

    @property
    def address(self) -> Tuple[str, int]:
        return self.sock.getsockname()

    def start(self) -> "FakeSsdp":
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
            except OSError:
                return
            if self.stopped:
                return
            headers: Dict[str, str] = {}
            for line in packet.decode(errors="replace").split("\r\n")[1:]:
                k, _, v = line.partition(":")
                headers[k.strip().lower()] = v.strip()
            if not packet.startswith(b"M-SEARCH ") or headers.get("st") != "roku:ecp" or headers.get("man") != '"ssdp:discover"':
                continue
            self.queries += 1
            if self.queries <= self.ignore:
                continue
            try:
                self.sock.sendto(b"\x00junk", client)
                self.sock.sendto(ssdp_reply("NOTAROKU", "http://127.0.0.1:1/", st="urn:dial-multiscreen-org:service:dial:1"), client)
                self.sock.sendto(ssdp_reply("ELSEWHERE", "http://192.0.2.7:8060/"), client)
                for _ in range(2):
                    for serial, port in self.devices:
                        self.sock.sendto(ssdp_reply(serial, f"http://127.0.0.1:{port}/"), client)
            except OSError:  # Stopped meanwhile.
                return
