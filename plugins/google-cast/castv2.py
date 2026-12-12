"""A small Google Cast (CASTV2) sender: TLS to the device's port 8009,
length-prefixed protobuf ``CastMessage`` frames with JSON payloads.
Standard library only; blocking calls, which the worker runs on a thread.

Each call opens its own connection, does one job and closes it, so there is
no session to keep alive or to lose. Closing it ends the virtual connection
to the platform but not the one to an app: a ``CLOSE`` tells an app that its
sender left on purpose, and the Default Media Receiver then quits, stopping
what it plays. An app's virtual connection ends with the socket, as other
Cast senders leave it. A command meant to end playback sends ``STOP``.

Cast devices present a certificate of their own, not one a public
authority signs, so the connection is encrypted but the device is not
authenticated: anything on the local network that answers on the device's
address is believed. That is the trust Cast senders on a home network have.

Errors are :class:`CastError`. ``sent`` says whether a command may have
reached the device, which decides between "nothing happened" and "outcome
unknown".
"""

import json
import socket
import ssl
import struct
import time
from typing import Any, Dict, List, Optional, Tuple

CONNECTION = "urn:x-cast:com.google.cast.tp.connection"
HEARTBEAT = "urn:x-cast:com.google.cast.tp.heartbeat"
RECEIVER = "urn:x-cast:com.google.cast.receiver"
MEDIA = "urn:x-cast:com.google.cast.media"
SENDER = "sender-portos"
PLATFORM = "receiver-0"
# The Default Media Receiver: plays a media URL without an app of its own.
DEFAULT_MEDIA_RECEIVER = "CC1AD845"
MAX_FRAME = 64 * 1024
# Payload types a device answers a request with when it refuses it.
REFUSALS = ("INVALID_REQUEST", "LAUNCH_ERROR", "LOAD_FAILED", "LOAD_CANCELLED", "INVALID_PLAYER_STATE", "INVALID_MEDIA_SESSION_ID")


class CastError(Exception):
    """A failed Cast call.

    ``sent``: the command may have reached the device. ``refusal``: the
    device answered with a refusal of this type (it then changed nothing).
    """

    def __init__(self, message: str, sent: bool = False, refusal: Optional[str] = None) -> None:
        super().__init__(message)
        self.message = message
        self.sent = sent
        self.refusal = refusal


def _varint(n: int) -> bytes:
    out = b""
    while True:
        low = n & 0x7F
        n >>= 7
        if n:
            out += bytes([low | 0x80])
        else:
            return out + bytes([low])


def _text(field: int, value: str) -> bytes:
    raw = value.encode()
    return _varint(field << 3 | 2) + _varint(len(raw)) + raw


def encode(source: str, destination: str, namespace: str, payload: Dict[str, Any]) -> bytes:
    """One frame: a 4-byte big-endian length, then the CastMessage
    (protocol_version 0, source, destination, namespace, payload_type 0
    (string), payload_utf8)."""
    body = (
        _varint(1 << 3)
        + _varint(0)
        + _text(2, source)
        + _text(3, destination)
        + _text(4, namespace)
        + _varint(5 << 3)
        + _varint(0)
        + _text(6, json.dumps(payload, separators=(",", ":")))
    )
    return struct.pack(">I", len(body)) + body


def _read_varint(buf: bytes, i: int) -> Tuple[int, int]:
    value, shift = 0, 0
    while True:
        if i >= len(buf) or shift > 63:
            raise ValueError("truncated varint")
        byte = buf[i]
        i += 1
        value |= (byte & 0x7F) << shift
        shift += 7
        if byte < 0x80:
            return value, i


def decode(body: bytes) -> Dict[int, Any]:
    """The CastMessage's fields by number; unknown fields are kept and ignored."""
    fields: Dict[int, Any] = {}
    i = 0
    while i < len(body):
        key, i = _read_varint(body, i)
        number, wire = key >> 3, key & 7
        if wire == 0:
            fields[number], i = _read_varint(body, i)
        elif wire == 2:
            length, i = _read_varint(body, i)
            if i + length > len(body):
                raise ValueError("truncated field")
            fields[number] = body[i : i + length]
            i += length
        else:
            raise ValueError(f"unsupported wire type {wire}")
    return fields


class Connection:
    """One connection to a device's platform receiver, with virtual
    connections opened to apps as needed."""

    def __init__(self, host: str, port: int, timeout: float, context: Optional[ssl.SSLContext] = None) -> None:
        self.deadline = time.monotonic() + timeout
        self.timeout = timeout
        self.next_id = 0
        self.sent = False
        self.connected: List[str] = []
        if context is None:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
            context.check_hostname = False
            context.verify_mode = ssl.CERT_NONE
        try:
            raw = socket.create_connection((host, port), timeout=timeout)
        except OSError as e:
            raise CastError(f"cannot reach the Cast device at {host}:{port}: {e}") from None
        try:
            self.sock = context.wrap_socket(raw)
        except (OSError, ssl.SSLError) as e:
            raw.close()
            raise CastError(f"TLS with the Cast device at {host}:{port} failed: {e}") from None
        self.join(PLATFORM)

    def __enter__(self) -> "Connection":
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    def close(self) -> None:
        """Closes the platform's virtual connection, then the socket. No
        ``CLOSE`` goes to an app (see the module's notes): the Default Media
        Receiver quits when its last sender closes, stopping playback."""
        try:
            self.sock.sendall(encode(SENDER, PLATFORM, CONNECTION, {"type": "CLOSE"}))
        except OSError:
            pass
        try:
            self.sock.close()
        except OSError:
            pass

    def join(self, destination: str) -> None:
        """Opens the virtual connection a receiver or app needs before it answers."""
        if destination not in self.connected:
            self._send(destination, CONNECTION, {"type": "CONNECT", "origin": {}})
            self.connected.append(destination)

    def _send(self, destination: str, namespace: str, payload: Dict[str, Any]) -> None:
        try:
            self.sock.sendall(encode(SENDER, destination, namespace, payload))
        except OSError as e:
            raise CastError(f"sending to the Cast device failed: {e}", sent=self.sent) from None

    def _read_exact(self, n: int) -> bytes:
        data = b""
        while len(data) < n:
            remaining = self.deadline - time.monotonic()
            if remaining <= 0:
                raise socket.timeout("timed out")
            self.sock.settimeout(remaining)
            chunk = self.sock.recv(n - len(data))
            if not chunk:
                raise ConnectionError("the device closed the connection")
            data += chunk
        return data

    def _receive(self) -> Tuple[str, str, Dict[str, Any]]:
        """The next message: (source, namespace, payload)."""
        (length,) = struct.unpack(">I", self._read_exact(4))
        if length > MAX_FRAME:
            raise ValueError(f"frame of {length} bytes is too large")
        fields = decode(self._read_exact(length))
        source = fields.get(2, b"").decode(errors="replace")
        namespace = fields.get(4, b"").decode(errors="replace")
        payload = json.loads(fields.get(6, b"{}") or b"{}")
        if not isinstance(payload, dict):
            raise ValueError("payload is not an object")
        return source, namespace, payload

    def request(self, destination: str, namespace: str, payload: Dict[str, Any], command: bool = False) -> Dict[str, Any]:
        """Sends ``payload`` with a new request ID and returns the device's
        answer to it. ``command``: the request changes something, so a
        failure after sending it leaves the outcome unknown."""
        self.next_id += 1
        request_id = self.next_id
        self._send(destination, namespace, dict(payload, requestId=request_id))
        if command:
            self.sent = True
        try:
            while True:
                source, ns, answer = self._receive()
                if ns == HEARTBEAT and answer.get("type") == "PING":
                    self._send(source, HEARTBEAT, {"type": "PONG"})
                    continue
                if ns == namespace and answer.get("requestId") == request_id:
                    kind = str(answer.get("type", ""))
                    if kind in REFUSALS:
                        reason = answer.get("reason") or answer.get("detailedErrorCode") or kind
                        raise CastError(f"the Cast device refused the request: {reason}", refusal=kind)
                    return answer
        except CastError:
            raise
        except socket.timeout:
            raise CastError("the Cast device did not answer in time", sent=self.sent) from None
        except (OSError, ValueError) as e:
            raise CastError(f"reading from the Cast device failed: {e}", sent=self.sent) from None

    def receiver_status(self) -> Dict[str, Any]:
        return self.request(PLATFORM, RECEIVER, {"type": "GET_STATUS"}).get("status") or {}

    def media_status(self, app: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        """The app's current media session, or None when it has none."""
        if not supports_media(app):
            return None
        transport = str(app.get("transportId") or "")
        if not transport:
            return None
        self.join(transport)
        sessions = self.request(transport, MEDIA, {"type": "GET_STATUS"}).get("status") or []
        return sessions[0] if sessions and isinstance(sessions[0], dict) else None


def supports_media(app: Dict[str, Any]) -> bool:
    return any(isinstance(n, dict) and n.get("name") == MEDIA for n in app.get("namespaces") or [])


def foreground_app(status: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    """The running app, ignoring the idle screen (backdrop)."""
    for app in status.get("applications") or []:
        if isinstance(app, dict) and not app.get("isIdleScreen"):
            return app
    return None


def read_status(host: str, port: int, timeout: float) -> Dict[str, Any]:
    """The device's volume, foreground app and media session:
    ``{"volume": {...}, "app": {...} | None, "media": {...} | None}``."""
    with Connection(host, port, timeout) as c:
        status = c.receiver_status()
        app = foreground_app(status)
        media = c.media_status(app) if app else None
        return {"volume": status.get("volume") or {}, "app": app, "media": media}


def set_volume(host: str, port: int, timeout: float, level: Optional[float] = None, muted: Optional[bool] = None) -> None:
    volume: Dict[str, Any] = {}
    if level is not None:
        volume["level"] = max(0.0, min(1.0, level))
    if muted is not None:
        volume["muted"] = muted
    with Connection(host, port, timeout) as c:
        c.request(PLATFORM, RECEIVER, {"type": "SET_VOLUME", "volume": volume}, command=True)


def media_command(host: str, port: int, timeout: float, kind: str) -> bool:
    """Sends PLAY, PAUSE or STOP to the foreground app's media session.
    False when there is no media session to send it to (nothing is sent).
    STOP with no media session, or on the Default Media Receiver (which
    shows nothing but its media), stops the foreground app instead."""
    with Connection(host, port, timeout) as c:
        app = foreground_app(c.receiver_status())
        if app is None:
            return False
        if kind == "STOP" and app.get("appId") == DEFAULT_MEDIA_RECEIVER and app.get("sessionId"):
            c.request(PLATFORM, RECEIVER, {"type": "STOP", "sessionId": app["sessionId"]}, command=True)
            return True
        media = c.media_status(app)
        if media is None or "mediaSessionId" not in media:
            if kind == "STOP" and app.get("sessionId"):
                c.request(PLATFORM, RECEIVER, {"type": "STOP", "sessionId": app["sessionId"]}, command=True)
                return True
            return False
        c.request(str(app["transportId"]), MEDIA, {"type": kind, "mediaSessionId": media["mediaSessionId"]}, command=True)
        return True


def load(host: str, port: int, timeout: float, media: Dict[str, Any], current_time: float = 0.0) -> None:
    """Starts the Default Media Receiver (unless it already runs) and loads ``media``."""
    with Connection(host, port, timeout) as c:
        app = foreground_app(c.receiver_status())
        if app is None or app.get("appId") != DEFAULT_MEDIA_RECEIVER:
            status = c.request(PLATFORM, RECEIVER, {"type": "LAUNCH", "appId": DEFAULT_MEDIA_RECEIVER}, command=True).get("status") or {}
            app = foreground_app(status)
            # A launch is answered when the receiver starts, which may be
            # before it lists its transport; ask until it does.
            while app is None or app.get("appId") != DEFAULT_MEDIA_RECEIVER or not app.get("transportId"):
                if time.monotonic() >= c.deadline:
                    raise CastError("the media receiver did not start in time", sent=True)
                time.sleep(0.2)
                app = foreground_app(c.receiver_status())
        transport = str(app["transportId"])
        c.join(transport)
        c.request(transport, MEDIA, {"type": "LOAD", "media": media, "autoplay": True, "currentTime": current_time}, command=True)
