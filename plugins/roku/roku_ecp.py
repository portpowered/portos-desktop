"""A small Roku External Control Protocol (ECP) client: plain HTTP to the
device's port 8060. Standard library only; blocking calls, which the worker
runs on a thread.

Each call opens its own connection, does one request and closes it. Replies
are XML, read with a size cap and parsed with ``xml.etree`` after refusing
any document type declaration (and with it entity expansion).

ECP has no authentication: anything on the local network may use it, unless
the device's "Control by mobile apps" setting limits or disables it. With
"Limited", the device answers 403 to commands (and to some queries); with
"Disabled", nothing listens on port 8060.

Errors are :class:`EcpError`. ``sent`` says whether a command may have
reached the device, which decides between "nothing happened" and "outcome
unknown"; ``status`` is the HTTP status when the device answered with an
error (it then did nothing).
"""

import http.client
import re
import socket
import urllib.parse
import xml.etree.ElementTree as ET
from typing import Any, Dict, List, Optional

DEFAULT_PORT = 8060
MAX_REPLY = 256 * 1024
# What an app ID may look like: numeric store IDs ("12"), TV inputs
# ("tvinput.hdmi1") and the side-loaded developer app ("dev").
APP_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")
# The ECP keys this plugin sends, and nothing else.
KEYS = ("Play", "Rev", "Fwd", "Home", "VolumeUp", "VolumeDown", "PowerOn", "PowerOff")


class EcpError(Exception):
    """A failed ECP call.

    ``sent``: the command may have reached the device. ``status``: the
    device answered with this HTTP error status, and so did nothing.
    """

    def __init__(self, message: str, sent: bool = False, status: Optional[int] = None) -> None:
        super().__init__(message)
        self.message = message
        self.sent = sent
        self.status = status


def request(host: str, port: int, timeout: float, method: str, path: str) -> bytes:
    """One HTTP request; the reply body on a 2xx status."""
    conn = http.client.HTTPConnection(host, port, timeout=timeout)
    command = method == "POST"
    try:
        try:
            conn.connect()
        except OSError as e:
            raise EcpError(f"cannot reach the Roku device at {host}:{port}: {e}") from None
        try:
            conn.request(method, path, body=b"" if command else None, headers={"Accept": "application/xml"})
            reply = conn.getresponse()
            body = reply.read(MAX_REPLY + 1)
        except (OSError, http.client.HTTPException) as e:
            # The request may have been read and acted on before the device
            # went away or the reply was lost.
            what = "did not answer in time" if isinstance(e, socket.timeout) else f"stopped answering ({e or type(e).__name__})"
            raise EcpError(f"the Roku device at {host}:{port} {what}", sent=command) from None
    finally:
        conn.close()
    if reply.status == 403:
        raise EcpError(f"the Roku device at {host}:{port} refused {method} {path} (403 Forbidden)", status=403)
    if not 200 <= reply.status < 300:
        raise EcpError(f"the Roku device at {host}:{port} answered {method} {path} with {reply.status} {reply.reason}", status=reply.status)
    if len(body) > MAX_REPLY:
        raise EcpError(f"the Roku device at {host}:{port} sent a reply larger than {MAX_REPLY} bytes")
    return body


def parse(body: bytes) -> ET.Element:
    if b"<!DOCTYPE" in body.upper() or b"<!ENTITY" in body.upper():
        raise EcpError("the Roku device sent XML with a document type declaration")
    try:
        return ET.fromstring(body)
    except ET.ParseError as e:
        raise EcpError(f"the Roku device sent malformed XML: {e}") from None


def query(host: str, port: int, timeout: float, what: str) -> ET.Element:
    return parse(request(host, port, timeout, "GET", f"/query/{what}"))


def device_info(host: str, port: int, timeout: float) -> Dict[str, str]:
    """``/query/device-info`` as a flat dict of element name to text, such
    as ``serial-number``, ``user-device-name``, ``model-name``, ``is-tv``
    and ``power-mode``."""
    root = query(host, port, timeout, "device-info")
    if root.tag != "device-info":
        raise EcpError(f"the device at {host}:{port} sent no Roku device-info")
    return {child.tag: (child.text or "").strip() for child in root if len(child) == 0}


def apps(host: str, port: int, timeout: float) -> List[Dict[str, str]]:
    """``/query/apps``: the installed apps (``id``, ``name``, ``type``)."""
    root = query(host, port, timeout, "apps")
    found = []
    for app in root.iter("app"):
        app_id = app.get("id") or ""
        if APP_ID.match(app_id):
            found.append({"id": app_id, "name": (app.text or "").strip(), "type": app.get("type") or ""})
    return found


def active_app(host: str, port: int, timeout: float) -> Optional[Dict[str, str]]:
    """``/query/active-app``: the app in front, or None on the home screen.
    A screensaver over an app is not the app in front; the app under it is."""
    root = query(host, port, timeout, "active-app")
    app = root.find("app")
    if app is None or not APP_ID.match(app.get("id") or ""):
        return None
    return {"id": str(app.get("id")), "name": (app.text or "").strip(), "type": app.get("type") or ""}


def media_player(host: str, port: int, timeout: float) -> Dict[str, Any]:
    """``/query/media-player``: the player ``state`` (``play``, ``pause``,
    ``buffer``, ``open``, ``stop``, ``close``, ``none``...), and when known
    the app playing (``appId``, ``appName``) and ``positionMs``."""
    root = query(host, port, timeout, "media-player")
    if root.tag != "player":
        raise EcpError("the Roku device sent no media-player state")
    result: Dict[str, Any] = {"state": (root.get("state") or "none").lower()}
    plugin = root.find("plugin")
    if plugin is not None:
        if APP_ID.match(plugin.get("id") or ""):
            result["appId"] = str(plugin.get("id"))
        if plugin.get("name"):
            result["appName"] = str(plugin.get("name"))
    position = re.match(r"^\s*(\d+)\s*ms\s*$", root.findtext("position") or "")
    if position:
        result["positionMs"] = int(position.group(1))
    return result


def optional(fn: Any, *args: Any) -> Any:
    """A query the device may refuse (403 with "Control by mobile apps" set
    to Limited, 404 on older models): None then. Other errors are raised."""
    try:
        return fn(*args)
    except EcpError as e:
        if e.status in (403, 404):
            return None
        raise


def read_state(host: str, port: int, timeout: float) -> Dict[str, Any]:
    """Everything the worker reports: ``info`` (device-info), ``apps``,
    ``active`` (the app in front, or None) and ``media`` (media-player).
    ``apps`` and ``media`` are None when the device refuses those queries;
    ``active`` is then ``{}``."""
    info = device_info(host, port, timeout)
    installed = optional(apps, host, port, timeout)
    try:
        active: Optional[Dict[str, str]] = active_app(host, port, timeout) or {}
    except EcpError as e:
        if e.status not in (403, 404):
            raise
        active = None
    media = optional(media_player, host, port, timeout)
    return {"info": info, "apps": installed, "active": active, "media": media}


def check_app_id(app_id: str) -> str:
    if not APP_ID.match(app_id):
        raise ValueError(f"not a Roku app ID: {app_id!r}")
    return app_id


def keypress(host: str, port: int, timeout: float, key: str, times: int = 1) -> None:
    """Presses ``key`` ``times`` times, one request after the other. If a
    press fails after an earlier one went through, the error has ``sent``
    set and no ``status``: the device has acted on part of it."""
    if key not in KEYS:
        raise ValueError(f"not a key this plugin sends: {key!r}")
    for done in range(times):
        try:
            request(host, port, timeout, "POST", f"/keypress/{key}")
        except EcpError as e:
            if done == 0:
                raise
            raise EcpError(f"{e.message}, after {done} of {times} {key} presses went through", sent=True) from None


def launch(host: str, port: int, timeout: float, app_id: str, params: Optional[List[Any]] = None) -> None:
    """Starts an app, with optional launch parameters (deep linking, such
    as ``contentId`` and ``mediaType``)."""
    path = "/launch/" + urllib.parse.quote(check_app_id(app_id), safe="")
    if params:
        path += "?" + urllib.parse.urlencode(params)
    request(host, port, timeout, "POST", path)
