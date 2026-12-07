"""Port OS plugin SDK for Python workers (architecture plan, "Python SDK shape").

Subclass :class:`Instance`, mark message handlers with :func:`message`, and
call :func:`run`. The SDK speaks the plugin protocol for you: newline-delimited
JSON-RPC 2.0 on stdio, the handshake, instance binding, concurrent requests,
host requests such as ``secret/get`` and ``media/create``, and shutdown.

stdout carries protocol frames only. Print diagnostics to stderr; the host
forwards them to its log.

The SDK uses only the standard library and mirrors the Rust SDK
(``crates/portos-plugin-sdk``).
"""

from __future__ import annotations

import asyncio
import contextvars
import hashlib
import ipaddress
import json
import os
import re
import subprocess
import sys
import threading
import time
import traceback
from typing import Any, Awaitable, Callable, Dict, List, Optional, Tuple, Union

__all__ = [
    "CAPABILITY_PREFIX",
    "PROTOCOL_VERSION",
    "Context",
    "Instance",
    "RpcError",
    "message",
    "neighbor_mac",
    "normalize_mac",
    "route",
    "run",
]

PROTOCOL_VERSION = 1
CAPABILITY_PREFIX = "port1/systems/zero/capability-interfaces/"
MAX_FRAME_BYTES = 1024 * 1024

# JSON-RPC and Port OS error codes (crates/portos-jsonrpc).
PARSE_ERROR = -32700
INVALID_REQUEST = -32600
METHOD_NOT_FOUND = -32601
INVALID_PARAMS = -32602
INTERNAL_ERROR = -32603
UNAVAILABLE = -32001
OVERLOADED = -32002
DENIED = -32003
TIMEOUT = -32004
INCOMPATIBLE_PROTOCOL = -32005
OUTCOME_UNKNOWN = -32006
NOT_FOUND = -32007
INVALID_CONFIG = -32008
UNSUPPORTED = -32009
CONFLICT = -32010

_TYPE_NAMES = {
    UNAVAILABLE: "UNAVAILABLE",
    OVERLOADED: "OVERLOADED",
    DENIED: "DENIED",
    TIMEOUT: "TIMEOUT",
    INCOMPATIBLE_PROTOCOL: "INCOMPATIBLE_PROTOCOL",
    OUTCOME_UNKNOWN: "OUTCOME_UNKNOWN",
    NOT_FOUND: "NOT_FOUND",
    INVALID_CONFIG: "INVALID_CONFIG",
    UNSUPPORTED: "UNSUPPORTED",
    CONFLICT: "CONFLICT",
}

# Methods that act on the started instance and must name it.
# The request being handled, and its dispatchId for message/dispatch, for
# Context.progress. Each request runs in its own task, so these are per
# request.
_CURRENT_REQUEST: "contextvars.ContextVar[Any]" = contextvars.ContextVar("portos_request", default=None)
_CURRENT_DISPATCH: "contextvars.ContextVar[Optional[str]]" = contextvars.ContextVar("portos_dispatch", default=None)

_BOUND_METHODS = {"instance/stop", "instance/health", "routes/enumerate", "attributes/query", "message/dispatch"}


class RpcError(Exception):
    """A typed error returned to the host. ``reason`` becomes ``data.reason``."""

    def __init__(self, code: int, message: str, reason: Optional[str] = None) -> None:
        super().__init__(message)
        self.code = code
        self.message = message
        self.reason = reason

    def to_json(self) -> Dict[str, Any]:
        error: Dict[str, Any] = {"code": self.code, "message": self.message}
        data: Dict[str, Any] = {}
        if self.code in _TYPE_NAMES:
            data["type"] = _TYPE_NAMES[self.code]
        if self.reason:
            data["reason"] = self.reason
        if data:
            error["data"] = data
        return error


def message(ref: str) -> Callable[[Callable[..., Awaitable[Any]]], Callable[..., Awaitable[Any]]]:
    """Marks an :class:`Instance` method as the handler for ``interface/name``.

    The handler is called as ``await handler(native_id, message)`` and returns
    ``None`` (completed) or a response message dict.

    >>> class Light(Instance):
    ...     @message("power/turn-off")
    ...     async def turn_off(self, native_id, msg): ...
    """

    def mark(fn: Callable[..., Awaitable[Any]]) -> Callable[..., Awaitable[Any]]:
        fn.__portos_message__ = ref  # type: ignore[attr-defined]
        return fn

    return mark


def _interface(name: str, spec: Union[str, Dict[str, Any]]) -> Dict[str, Any]:
    if isinstance(spec, str):
        return {"name": _namespace(name), "version": spec}
    result: Dict[str, Any] = {"name": _namespace(name), "version": spec["version"]}
    if spec.get("messages") is not None:
        result["messages"] = list(spec["messages"])
    if spec.get("configuration") is not None:
        result["configuration"] = dict(spec["configuration"])
    return result


def route(
    native_id: str,
    display_name: str,
    interfaces: Dict[str, Union[str, Dict[str, Any]]],
    attributes: Optional[Dict[str, Any]] = None,
    availability: str = "ready",
    ontological_types: Optional[List[str]] = None,
    manufacturer: Optional[str] = None,
    model: Optional[str] = None,
    mac_addresses: Optional[List[Optional[str]]] = None,
) -> Dict[str, Any]:
    """Builds a route for :meth:`Instance.enumerate_routes`.

    ``interfaces`` maps a capability interface (``"power"`` or a full
    namespace) to its version (``"1.0"``), or to ``{"version", "messages",
    "configuration"}``: ``messages`` lists the interface's inbound messages
    the route implements when only some, and ``configuration`` is the
    interface's configuration for the route. ``ontological_types`` says what
    kind of device it is, from the Port OS catalog (``["TELEVISION"]``),
    most specific first. ``manufacturer`` and ``model`` are what the device
    reports about itself; blank ones are left out. ``mac_addresses`` are the
    device's hardware addresses, which let Port OS tell that two routes are
    one device; only those :func:`normalize_mac` accepts are kept, each once.
    """
    result: Dict[str, Any] = {
        "nativeId": native_id,
        "displayName": display_name,
        "interfaces": [_interface(name, spec) for name, spec in interfaces.items()],
        "availability": availability,
    }
    if attributes:
        result["attributes"] = attributes
    if ontological_types:
        result["ontologicalTypes"] = list(ontological_types)
    for key, value in (("manufacturer", manufacturer), ("model", model)):
        if value and value.strip():
            result[key] = value.strip()
    macs: List[str] = []
    for mac in (normalize_mac(m) for m in mac_addresses or [] if m):
        if mac and mac not in macs:
            macs.append(mac)
    if macs:
        result["macAddresses"] = macs
    return result


_MAC = re.compile(r"(?<![0-9A-Fa-f:-])(?:[0-9A-Fa-f]{1,2}[:-]){5}[0-9A-Fa-f]{1,2}(?![0-9A-Fa-f:-])")


def normalize_mac(raw: Optional[str]) -> Optional[str]:
    """A MAC address in the form routes carry (``00:0e:58:a0:b1:c2``), or
    None when ``raw`` does not name a device's hardware.

    Takes six octets separated by ``:`` or ``-`` (an octet may drop its
    leading zero, as macOS prints them) or twelve hex digits. Refuses all
    zeros, group (multicast) addresses and locally administered ones, such
    as the private addresses phones and computers make up per network.
    Mirrors ``portos_domain::normalize_mac``.
    """
    text = (raw or "").strip()
    if re.fullmatch(r"[0-9A-Fa-f]{12}", text):
        octets = [text[i : i + 2] for i in range(0, 12, 2)]
    elif _MAC.fullmatch(text):
        octets = [o.zfill(2) for o in re.split(r"[:-]", text)]
    else:
        return None
    first = int(octets[0], 16)
    if first & 0b11 or all(int(o, 16) == 0 for o in octets):
        return None
    return ":".join(octets).lower()


_NEIGHBORS: Dict[str, Tuple[Optional[str], float]] = {}
_NEIGHBORS_LOCK = threading.Lock()
NEIGHBOR_HIT_SECONDS = 300.0
NEIGHBOR_MISS_SECONDS = 60.0


def neighbor_mac(host: str, timeout: float = 2.0) -> Optional[str]:
    """The hardware address this computer's neighbor (ARP) table holds for
    ``host``, an IPv4 address on the local network, or None.

    Reads the table only (``/proc/net/arp`` on Linux, ``arp`` elsewhere) and
    sends nothing: the entry is there because the plugin just talked to the
    device. A host off the local network has no entry, so a router's address
    is never returned for it. Blocking; call it off the event loop. Answers
    are kept for a few minutes.
    """
    try:
        ip = ipaddress.IPv4Address(host.strip())
    except ValueError:
        return None
    if ip.is_loopback or ip.is_multicast or ip.is_unspecified:
        return None
    key, now = str(ip), time.monotonic()
    with _NEIGHBORS_LOCK:
        cached = _NEIGHBORS.get(key)
        if cached is not None and now < cached[1]:
            return cached[0]
    mac = _parse_neighbors(_read_neighbors(key, timeout), key)
    with _NEIGHBORS_LOCK:
        _NEIGHBORS[key] = (mac, now + (NEIGHBOR_HIT_SECONDS if mac else NEIGHBOR_MISS_SECONDS))
    return mac


def _read_neighbors(ip: str, timeout: float) -> str:
    try:
        if sys.platform.startswith("linux") and os.path.exists("/proc/net/arp"):
            with open("/proc/net/arp", encoding="ascii", errors="replace") as f:
                return f.read()
        args = ["arp", "-a", ip] if sys.platform == "win32" else ["arp", "-n", ip]
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        done = subprocess.run(args, capture_output=True, text=True, timeout=timeout, creationflags=flags, check=False)
        return done.stdout
    except (OSError, subprocess.SubprocessError):
        return ""


def _parse_neighbors(table: str, ip: str) -> Optional[str]:
    """The MAC on the line of ``table`` for ``ip``: Windows ``arp -a``,
    macOS and BSD ``arp -n``, and Linux ``/proc/net/arp`` all put the
    address and its MAC on one line."""
    for line in table.splitlines():
        tokens = [t.strip("()") for t in line.split()]
        if ip not in tokens:
            continue
        found = _MAC.search(line)
        if found:
            return normalize_mac(found.group(0))
    return None


def _namespace(interface: str) -> str:
    return interface if "/" in interface else CAPABILITY_PREFIX + interface


def _short(namespace: str) -> str:
    return namespace[len(CAPABILITY_PREFIX) :] if namespace.startswith(CAPABILITY_PREFIX) else namespace


class Context:
    """Host services for a started instance."""

    def __init__(self, conn: "_Connection", instance_id: str, data_directory: str, media: bool = False) -> None:
        self._conn = conn
        self.instance_id = instance_id
        self.data_directory = data_directory
        self._media = media

    def supports_media(self) -> bool:
        """Whether the host stores media for this worker (``hostCapabilities.media``)."""
        return self._media

    async def store_media(self, mime_type: str, data: bytes) -> Dict[str, Any]:
        """Stores one media object with the host and returns it.

        Asks for a destination (``media/create``), writes ``data`` to it and
        commits it with its SHA-256 (``media/commit``). The result has
        ``mediaId``, ``mimeType``, ``byteLength``, ``sha256``, ``url`` (a
        ``portos-media:`` URL to return for ``responseFormat: URL``) and
        ``expiresAt``. Raises ``UNSUPPORTED`` when the host has no store and
        the host's typed error when it refuses (type, size, quota, mismatch).
        """
        if not self._media:
            raise RpcError(UNSUPPORTED, "the host does not store media for this worker")
        created = await self._conn.request(
            "media/create",
            {"instanceId": self.instance_id, "mimeType": mime_type, "byteLength": len(data)},
            timeout=30.0,
        )
        if not isinstance(created, dict) or not isinstance(created.get("path"), str) or not isinstance(created.get("mediaId"), str):
            raise RpcError(INTERNAL_ERROR, "malformed media/create result")

        def write() -> None:
            # The host created the file; open it without creating or following
            # anything new, and replace its (empty) contents.
            with open(created["path"], "r+b") as f:
                f.write(data)
                f.truncate()

        try:
            await asyncio.get_running_loop().run_in_executor(None, write)
        except OSError as e:
            raise RpcError(INTERNAL_ERROR, f"cannot write the media destination: {e}") from e
        committed = await self._conn.request(
            "media/commit",
            {"instanceId": self.instance_id, "mediaId": created["mediaId"], "sha256": hashlib.sha256(data).hexdigest()},
            timeout=30.0,
        )
        if not isinstance(committed, dict) or not isinstance(committed.get("url"), str):
            raise RpcError(INTERNAL_ERROR, "malformed media/commit result")
        return committed

    async def publish_attributes(self, native_id: str, revision: int, attributes: Dict[str, Any]) -> None:
        """Reports observed attribute values for one route."""
        self._conn.notify(
            "attributes/changed",
            {"instanceId": self.instance_id, "nativeId": native_id, "revision": revision, "attributes": attributes},
        )

    async def progress(self, message: Optional[str] = None, fraction: Optional[float] = None) -> None:
        """Tells the host how the request being handled is going
        (``request/progress``): a short ``message`` and how much is done as
        a ``fraction`` from 0 to 1. Best effort, and only from the task that
        handles the request (such as a message handler); elsewhere it does
        nothing. It changes no deadline."""
        request_id = _CURRENT_REQUEST.get()
        if request_id is None:
            return
        params: Dict[str, Any] = {"instanceId": self.instance_id, "id": request_id}
        dispatch_id = _CURRENT_DISPATCH.get()
        if dispatch_id is not None:
            params["dispatchId"] = dispatch_id
        if message is not None:
            params["message"] = message
        if fraction is not None:
            params["fraction"] = fraction
        self._conn.notify("request/progress", params)

    async def routes_changed(self, revision: int) -> None:
        """Tells the host to enumerate routes again."""
        self._conn.notify("routes/changed", {"instanceId": self.instance_id, "revision": revision})

    async def publish_event(self, native_id: str, name: str, body: Any = None) -> None:
        """Publishes an event of one route that must not be lost, named
        ``interface/event``. Returns once the host has stored it for
        delivery to Port OS Cloud; raises :class:`RpcError` if it was not
        kept (for example ``DENIED`` when the instance is not shared)."""
        params = {"instanceId": self.instance_id, "nativeId": native_id, "name": name, "body": body if body is not None else {}}
        await self._conn.request("message/publish", params, timeout=10.0)

    async def secret(self, name: str) -> str:
        """Reads a secret the manifest declares in ``permissions.secrets``."""
        result = await self._conn.request("secret/get", {"instanceId": self.instance_id, "name": name}, timeout=10.0)
        if not isinstance(result, dict) or not isinstance(result.get("value"), str):
            raise RpcError(INTERNAL_ERROR, "malformed secret/get result")
        return result["value"]


class Instance:
    """One plugin instance. Override what the plugin supports.

    ``routes_revision`` is reported with :meth:`enumerate_routes`; increase it
    and call :meth:`Context.routes_changed` when the inventory changes.
    """

    routes_revision = 1

    async def validate_config(self, config: Dict[str, Any]) -> None:
        """Checks settings beyond what ``config.schema.json`` can say, before
        :meth:`start`. Must not change anything; raise ``RpcError(INVALID_CONFIG,
        ...)`` to refuse them. The default accepts all."""

    async def start(self, ctx: Context, config: Dict[str, Any]) -> None:
        """Prepares the instance. Return only once routes can be enumerated."""

    async def enumerate_routes(self) -> List[Dict[str, Any]]:
        """The complete route inventory; see :func:`route`."""
        return []

    async def query_attributes(self, native_id: str, names: List[str]) -> Dict[str, Any]:
        raise RpcError(UNSUPPORTED, "attributes/query is not supported by this plugin")

    async def health(self) -> Dict[str, Any]:
        return {"status": "ok"}

    async def stop(self) -> None:
        """Graceful, idempotent stop."""

    async def dispatch(self, native_id: str, msg: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        """Routes a message to the :func:`message` handler for it."""
        header = msg.get("header") or {}
        ref = f"{_short(str(header.get('namespace', '')))}/{header.get('name', '')}"
        for attr in dir(type(self)):
            handler = getattr(self, attr, None)
            if getattr(handler, "__portos_message__", None) == ref:
                return await handler(native_id, msg)  # type: ignore[misc]
        raise RpcError(UNSUPPORTED, f"unsupported message {ref}")


class _Connection:
    """Frames, correlation and writes. All methods run on the event loop."""

    def __init__(self) -> None:
        self._next_id = 0
        self._pending: Dict[int, "asyncio.Future[Any]"] = {}

    def send(self, frame: Dict[str, Any]) -> None:
        data = json.dumps(frame, ensure_ascii=False, separators=(",", ":")).encode("utf-8") + b"\n"
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()

    def notify(self, method: str, params: Any) -> None:
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    async def request(self, method: str, params: Any, timeout: float) -> Any:
        self._next_id += 1
        request_id = self._next_id
        future: "asyncio.Future[Any]" = asyncio.get_running_loop().create_future()
        self._pending[request_id] = future
        self.send({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params})
        try:
            return await asyncio.wait_for(future, timeout)
        except asyncio.TimeoutError:
            raise RpcError(TIMEOUT, f"{method} timed out") from None
        finally:
            self._pending.pop(request_id, None)

    def resolve(self, frame: Dict[str, Any]) -> None:
        future = self._pending.get(frame.get("id"))  # type: ignore[arg-type]
        if future is None or future.done():
            return
        error = frame.get("error")
        if isinstance(error, dict):
            future.set_exception(RpcError(int(error.get("code", INTERNAL_ERROR)), str(error.get("message", ""))))
        else:
            future.set_result(frame.get("result"))

    def fail_pending(self) -> None:
        for future in self._pending.values():
            if not future.done():
                future.set_exception(RpcError(UNAVAILABLE, "host closed the connection"))


class _Worker:
    def __init__(self, instance: Instance, version: str) -> None:
        self.instance = instance
        self.version = version
        self.conn = _Connection()
        self.initialized = False
        self.host_media = False
        self.instance_id: Optional[str] = None
        self.stopped = False
        self.inbox: "asyncio.Queue[Optional[bytes]]" = asyncio.Queue()
        self.tasks: "set[asyncio.Task[None]]" = set()
        # Requests still being handled, by ID, for request/cancel.
        self.running: "Dict[str, Tuple[Any, asyncio.Task[None]]]" = {}

    def _read_stdin(self, loop: asyncio.AbstractEventLoop) -> None:
        # Raw reads on fd 0, not sys.stdin.buffer: a daemon thread blocked
        # inside a buffered read holds its lock, and interpreter shutdown
        # then crashes (seen on Windows).
        fd = sys.stdin.fileno()
        pending = b""
        oversized = False
        while True:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                chunk = b""
            if not chunk:
                break
            pending += chunk
            while True:
                end = pending.find(b"\n")
                if end < 0:
                    if len(pending) > MAX_FRAME_BYTES:
                        # Drop the oversized frame's bytes; report it at its end.
                        oversized, pending = True, b""
                    break
                line, pending = pending[:end], pending[end + 1 :]
                if oversized or len(line) > MAX_FRAME_BYTES:
                    oversized = False
                    loop.call_soon_threadsafe(self.inbox.put_nowait, b"")
                elif line.strip():
                    loop.call_soon_threadsafe(self.inbox.put_nowait, line)
        loop.call_soon_threadsafe(self.inbox.put_nowait, None)

    async def serve(self) -> None:
        loop = asyncio.get_running_loop()
        threading.Thread(target=self._read_stdin, args=(loop,), daemon=True, name="portos-stdin").start()
        while True:
            raw = await self.inbox.get()
            if raw is None:
                break
            if raw == b"":
                self.conn.send({"jsonrpc": "2.0", "id": None, "error": RpcError(INVALID_REQUEST, "frame too large").to_json()})
                continue
            try:
                frame = json.loads(raw)
            except ValueError as e:
                self.conn.send({"jsonrpc": "2.0", "id": None, "error": RpcError(PARSE_ERROR, f"parse error: {e}").to_json()})
                continue
            if not isinstance(frame, dict):
                self.conn.send({"jsonrpc": "2.0", "id": None, "error": RpcError(INVALID_REQUEST, "not an object").to_json()})
            elif "method" in frame and "id" in frame:
                task = asyncio.ensure_future(self._request(frame))
                self.tasks.add(task)
                key = str(frame["id"])
                self.running[key] = (frame["id"], task)
                task.add_done_callback(lambda t, key=key: self._done(key, t))
            elif frame.get("method") == "request/cancel":
                self._cancel(frame.get("params"))
            elif "method" in frame:
                pass  # Other host notifications need no reply.
            else:
                self.conn.resolve(frame)
        self.conn.fail_pending()
        await self._stop()
        for task in list(self.tasks):
            task.cancel()

    def _done(self, key: str, task: "asyncio.Task[None]") -> None:
        self.tasks.discard(task)
        if self.running.get(key, (None, None))[1] is task:
            del self.running[key]

    def _cancel(self, params: Any) -> None:
        """request/cancel: the host gave up on a request. Its handler is
        cancelled (cooperatively: nothing it did is undone) and the request
        answered with TIMEOUT."""
        key = str(params.get("id")) if isinstance(params, dict) else None
        entry = self.running.pop(key, None) if key is not None else None
        if entry is not None and entry[1].cancel():
            self.conn.send({"jsonrpc": "2.0", "id": entry[0], "error": RpcError(TIMEOUT, "cancelled by the caller").to_json()})

    async def _stop(self) -> None:
        if self.instance_id is not None and not self.stopped:
            self.stopped = True
            try:
                await self.instance.stop()
            except Exception:  # noqa: BLE001 - a failing stop must not block exit
                traceback.print_exc(file=sys.stderr)

    async def _request(self, frame: Dict[str, Any]) -> None:
        request_id = frame.get("id")
        _CURRENT_REQUEST.set(request_id)
        params = frame.get("params")
        if frame.get("method") == "message/dispatch" and isinstance(params, dict) and isinstance(params.get("dispatchId"), str):
            _CURRENT_DISPATCH.set(params["dispatchId"])
        try:
            result = await self._call(str(frame.get("method")), frame.get("params") or {})
            self.conn.send({"jsonrpc": "2.0", "id": request_id, "result": result})
        except RpcError as e:
            self.conn.send({"jsonrpc": "2.0", "id": request_id, "error": e.to_json()})
        except (KeyError, TypeError, ValueError) as e:
            self.conn.send({"jsonrpc": "2.0", "id": request_id, "error": RpcError(INVALID_PARAMS, f"invalid params: {e}").to_json()})
        except Exception as e:  # noqa: BLE001 - report, never crash the worker
            traceback.print_exc(file=sys.stderr)
            self.conn.send({"jsonrpc": "2.0", "id": request_id, "error": RpcError(INTERNAL_ERROR, str(e)).to_json()})

    def _bound(self, params: Dict[str, Any]) -> None:
        claimed = params.get("instanceId")
        if self.instance_id is None:
            raise RpcError(UNAVAILABLE, "instance not started")
        if claimed != self.instance_id:
            raise RpcError(DENIED, f"worker serves instance {self.instance_id!r}, not {claimed!r}")

    async def _call(self, method: str, params: Dict[str, Any]) -> Any:
        if method not in ("initialize", "shutdown") and not self.initialized:
            raise RpcError(UNAVAILABLE, "initialize first")
        if method in _BOUND_METHODS:
            self._bound(params)
        if method == "initialize":
            offered = params["supportedProtocolVersions"]
            if PROTOCOL_VERSION not in offered:
                raise RpcError(INCOMPATIBLE_PROTOCOL, f"plugin speaks protocol {PROTOCOL_VERSION}; host offered {offered}")
            self.initialized = True
            self.host_media = (params.get("hostCapabilities") or {}).get("media") is True
            return {"protocolVersion": PROTOCOL_VERSION, "pluginVersion": self.version}
        if method == "plugin/describe":
            return {"pluginVersion": self.version, "sdk": "python"}
        if method == "config/validate":
            await self.instance.validate_config(params.get("config") or {})
            return {}
        if method == "instance/start":
            instance_id = params["instanceId"]
            if self.instance_id is not None and self.instance_id != instance_id:
                raise RpcError(CONFLICT, f"worker already serves instance {self.instance_id!r}")
            self.instance_id = instance_id
            ctx = Context(self.conn, instance_id, params["dataDirectory"], media=self.host_media)
            await self.instance.start(ctx, params.get("config") or {})
            return {}
        if method == "instance/stop":
            await self._stop()
            return {}
        if method == "instance/health":
            return await self.instance.health()
        if method == "routes/enumerate":
            routes = await self.instance.enumerate_routes()
            return {"revision": self.instance.routes_revision, "routes": routes}
        if method == "attributes/query":
            return {"attributes": await self.instance.query_attributes(params["nativeId"], params.get("names") or [])}
        if method == "message/dispatch":
            response = await self.instance.dispatch(params["localRouteId"], params["message"])
            result: Dict[str, Any] = {"outcome": "completed"}
            if response is not None:
                result["response"] = response
            return result
        if method == "shutdown":
            await self._stop()
            # Reply first; the main loop then exits on the queued sentinel.
            self.inbox.put_nowait(None)
            return None
        raise RpcError(METHOD_NOT_FOUND, f"method not found: {method}")


def _check_python_version() -> None:
    """Honors ``PORTOS_PYTHON_REQUIRES`` (the manifest's ``runtime.python``)."""
    required = os.environ.get("PORTOS_PYTHON_REQUIRES", "")
    try:
        major, minor = (int(p) for p in required.split(".")[:2])
    except ValueError:
        return
    if sys.version_info[:2] < (major, minor):
        found = ".".join(str(p) for p in sys.version_info[:3])
        print(f"portos_sdk: this plugin needs Python {required} or newer; found {found}", file=sys.stderr)
        sys.exit(78)


async def _serve(instance: Instance, version: str) -> None:
    # Made inside the running loop: on Python 3.9 the worker's queue binds
    # to the loop that is current when it is created.
    await _Worker(instance, version).serve()


def run(instance: Instance, version: str) -> None:
    """Serves ``instance`` on stdin/stdout until the host closes the stream
    or sends ``shutdown``."""
    _check_python_version()
    try:
        asyncio.run(_serve(instance, version))
    except KeyboardInterrupt:
        pass
