"""A small Philips Hue bridge client: the bridge's local REST API (CLIP v1)
over plain HTTP on the LAN. Standard library only; blocking calls, which the
worker runs on a thread.

Errors are :class:`BridgeError`. ``sent`` says whether the request may have
reached the bridge, which decides between "nothing happened" and "outcome
unknown" for commands.
"""

import http.client
import json
from typing import Any, Dict, List, Optional

# Hue error types (CLIP v1) the worker gives a meaning to.
UNAUTHORIZED = 1
RESOURCE_NOT_AVAILABLE = 3
LINK_BUTTON_NOT_PRESSED = 101


class BridgeError(Exception):
    """A failed bridge call.

    ``sent``: the request may have reached the bridge. ``hue_type``: the
    Hue error type when the bridge answered with an error. ``applied``: the
    bridge reported that part of a state change succeeded.
    """

    def __init__(self, message: str, sent: bool, hue_type: Optional[int] = None, applied: bool = False) -> None:
        super().__init__(message)
        self.message = message
        self.sent = sent
        self.hue_type = hue_type
        self.applied = applied


class Bridge:
    """One bridge at ``host`` (``"192.168.1.20"`` or ``"host:port"``)."""

    def __init__(self, host: str, application_key: str = "", timeout: float = 5.0) -> None:
        self.host = host
        self.key = application_key
        self.timeout = timeout

    def _call(self, method: str, path: str, body: Any = None) -> Any:
        conn = http.client.HTTPConnection(self.host, timeout=self.timeout)
        try:
            try:
                conn.connect()
            except (OSError, ValueError) as e:
                raise BridgeError(f"cannot reach the Hue bridge at {self.host}: {e}", sent=False) from e
            try:
                payload = None if body is None else json.dumps(body).encode()
                headers = {"Content-Type": "application/json"} if payload is not None else {}
                conn.request(method, path, body=payload, headers=headers)
                resp = conn.getresponse()
                data = resp.read()
            except (OSError, http.client.HTTPException) as e:
                raise BridgeError(f"the Hue bridge at {self.host} stopped answering: {e}", sent=True) from e
        finally:
            conn.close()
        if resp.status != 200:
            raise BridgeError(f"the Hue bridge answered HTTP {resp.status} for {method} {path}", sent=resp.status >= 500)
        try:
            return json.loads(data)
        except ValueError as e:
            raise BridgeError(f"the Hue bridge sent a malformed reply: {e}", sent=True) from e

    def _get(self, path: str) -> Dict[str, Any]:
        reply = self._call("GET", f"/api/{self.key}{path}")
        errors = _errors(reply)
        if errors:
            raise _hue_error(errors[0], sent=False)
        if not isinstance(reply, dict):
            raise BridgeError("the Hue bridge sent an unexpected reply", sent=False)
        return reply

    def lights(self) -> Dict[str, Dict[str, Any]]:
        """All lights, keyed by the bridge's light number."""
        return self._get("/lights")

    def light(self, light_id: str) -> Dict[str, Any]:
        return self._get(f"/lights/{light_id}")

    def set_state(self, light_id: str, state: Dict[str, Any]) -> None:
        """Changes a light's state. Raises unless every change succeeded."""
        reply = self._call("PUT", f"/api/{self.key}/lights/{light_id}/state", state)
        errors = _errors(reply)
        if errors:
            applied = isinstance(reply, list) and any(isinstance(r, dict) and "success" in r for r in reply)
            error = _hue_error(errors[0], sent=True)
            error.applied = applied
            raise error

    def pair(self, device_type: str) -> str:
        """Creates an application key. The bridge's link button must have been
        pressed within the last 30 seconds."""
        reply = self._call("POST", "/api", {"devicetype": device_type})
        errors = _errors(reply)
        if errors:
            raise _hue_error(errors[0], sent=True)
        try:
            return str(reply[0]["success"]["username"])
        except (IndexError, KeyError, TypeError) as e:
            raise BridgeError("the Hue bridge sent an unexpected pairing reply", sent=True) from e


def _errors(reply: Any) -> List[Dict[str, Any]]:
    if not isinstance(reply, list):
        return []
    return [r["error"] for r in reply if isinstance(r, dict) and isinstance(r.get("error"), dict)]


def _hue_error(error: Dict[str, Any], sent: bool) -> BridgeError:
    hue_type = error.get("type")
    description = error.get("description") or "unknown error"
    return BridgeError(f"the Hue bridge refused the request: {description}", sent=sent, hue_type=hue_type if isinstance(hue_type, int) else None)
