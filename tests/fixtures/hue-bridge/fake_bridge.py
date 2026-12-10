"""A fake Philips Hue bridge (CLIP v1 subset) for tests. Standard library only.

In-process::

    bridge = FakeBridge(); bridge.start(); ... bridge.stop()

As a process (the Rust L2 tests)::

    python fake_bridge.py [--key KEY]

prints ``127.0.0.1:<port>`` on the first stdout line and serves until stdin
closes.

It serves ``GET /api/<key>/lights``, ``GET /api/<key>/lights/<id>``,
``PUT /api/<key>/lights/<id>/state`` and ``POST /api`` (pairing), with the
bridge's error replies: type 1 for a wrong key, 3 for an unknown light, 101
when the link button was not pressed, 201 for changing an off light.
``drop_puts`` applies a change and then hangs up without answering, as a
bridge that crashes mid-request would.
"""

import argparse
import copy
import json
import socketserver
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Dict, List

DEFAULT_KEY = "test-application-key"

DEFAULT_LIGHTS: Dict[str, Dict[str, Any]] = {
    "1": {
        "name": "Living room",
        "type": "Extended color light",
        "uniqueid": "00:17:88:01:00:aa:bb:01-0b",
        "state": {"on": True, "bri": 254, "hue": 8418, "sat": 140, "ct": 366, "colormode": "ct", "reachable": True},
        "capabilities": {"control": {"ct": {"min": 153, "max": 500}}},
    },
    "2": {
        "name": "Hallway",
        "type": "Dimmable light",
        "uniqueid": "00:17:88:01:00:aa:bb:02-0b",
        "state": {"on": False, "bri": 127, "reachable": True},
    },
    "5": {
        "name": "Desk",
        "type": "Color temperature light",
        "uniqueid": "00:17:88:01:00:aa:bb:05-0b",
        "state": {"on": True, "bri": 200, "ct": 250, "colormode": "ct", "reachable": False},
        "capabilities": {"control": {"ct": {"min": 153, "max": 454}}},
    },
}


def error(kind: int, address: str, description: str) -> List[Dict[str, Any]]:
    return [{"error": {"type": kind, "address": address, "description": description}}]


class _Server(ThreadingHTTPServer):
    def server_bind(self) -> None:
        # HTTPServer.server_bind looks up the address's host name with
        # socket.getfqdn, a reverse DNS lookup that can take half a minute
        # per process where the resolver is slow (macOS CI runners). Nothing
        # here uses the name.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


class FakeBridge:
    def __init__(self, key: str = DEFAULT_KEY) -> None:
        self.key = key
        self.lights = copy.deepcopy(DEFAULT_LIGHTS)
        self.link_pressed = False
        self.drop_puts = False
        self.requests: List[str] = []
        self.lock = threading.Lock()
        self.server = _Server(("127.0.0.1", 0), self._handler())
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def host(self) -> str:
        return f"127.0.0.1:{self.server.server_address[1]}"

    def start(self) -> "FakeBridge":
        self.thread.start()
        return self

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(10)

    def state(self, light_id: str) -> Dict[str, Any]:
        with self.lock:
            return copy.deepcopy(self.lights[light_id]["state"])

    def _handle(self, method: str, path: str, body: Any) -> Any:
        """The reply, or None to hang up without one."""
        parts = [p for p in path.split("/") if p]
        with self.lock:
            self.requests.append(f"{method} {path}")
            if method == "POST" and parts == ["api"]:
                if not self.link_pressed:
                    return error(101, "", "link button not pressed")
                return [{"success": {"username": self.key}}]
            if len(parts) < 3 or parts[0] != "api" or parts[2] != "lights":
                return error(4, path, "method not available")
            if parts[1] != self.key:
                return error(1, "/" + "/".join(parts[2:]), "unauthorized user")
            if method == "GET" and len(parts) == 3:
                return self.lights
            light = self.lights.get(parts[3]) if len(parts) > 3 else None
            if light is None:
                return error(3, "/" + "/".join(parts[2:]), f"resource, /lights/{parts[3] if len(parts) > 3 else ''}, not available")
            if method == "GET" and len(parts) == 4:
                return light
            if method == "PUT" and parts[4:] == ["state"] and isinstance(body, dict):
                return self._set_state(parts[3], light, body)
            return error(4, path, "method not available")

    def _set_state(self, light_id: str, light: Dict[str, Any], body: Dict[str, Any]) -> Any:
        state = light["state"]
        turning_on = body.get("on") is True or (state["on"] and body.get("on") is not False)
        replies = []
        for key, value in body.items():
            address = f"/lights/{light_id}/state/{key}"
            if key != "on" and not turning_on:
                replies.extend(error(201, address, f"parameter, {key}, is not modifiable. Device is set to off."))
                continue
            if key not in state:
                replies.extend(error(6, address, f"parameter, {key}, not available"))
                continue
            state[key] = value
            if key == "ct":
                state["colormode"] = "ct"
            elif key in ("hue", "sat") and "colormode" in state:
                state["colormode"] = "hs"
            replies.append({"success": {address: value}})
        return None if self.drop_puts else replies

    def _handler(self):
        bridge = self

        class Handler(BaseHTTPRequestHandler):
            def _serve(self, method: str) -> None:
                length = int(self.headers.get("Content-Length") or 0)
                raw = self.rfile.read(length) if length else b""
                try:
                    body = json.loads(raw) if raw else None
                except ValueError:
                    body = None
                reply = bridge._handle(method, self.path, body)
                if reply is None:
                    self.close_connection = True
                    return
                data = json.dumps(reply).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self) -> None:  # noqa: N802 - http.server naming
                self._serve("GET")

            def do_PUT(self) -> None:  # noqa: N802
                self._serve("PUT")

            def do_POST(self) -> None:  # noqa: N802
                self._serve("POST")

            def log_message(self, format: str, *args: Any) -> None:  # noqa: A002 - quiet
                pass

        return Handler


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--key", default=DEFAULT_KEY)
    parser.add_argument("--link-pressed", action="store_true")
    args = parser.parse_args()
    bridge = FakeBridge(args.key)
    bridge.link_pressed = args.link_pressed
    bridge.start()
    print(bridge.host, flush=True)
    sys.stdin.read()  # Serve until the parent closes stdin (or exits).
    bridge.stop()
    return 0


if __name__ == "__main__":
    sys.exit(main())
