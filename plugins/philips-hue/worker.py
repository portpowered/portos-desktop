"""Philips Hue: each light on a Hue bridge becomes a Port OS device with the
canonical power, brightness, color and color-temperature interfaces.

Local only: the worker talks to the bridge on the LAN and never to the Hue
cloud. Config: ``bridge_host`` (address, optionally ``host:port``),
``request_timeout_ms``, ``poll_interval_ms`` (0 turns polling off). The
bridge application key is the ``application-key`` secret; ``pair.py``
creates one.

A light's native ID comes from its Zigbee unique ID, so it survives the
bridge renumbering lights and the bridge changing its IP address.
"""

import asyncio
import re
import sys
import time
from typing import Any, Dict, List, Optional, Tuple

from hue_bridge import RESOURCE_NOT_AVAILABLE, UNAUTHORIZED, Bridge, BridgeError
from portos_sdk import (
    DENIED,
    INVALID_CONFIG,
    INVALID_PARAMS,
    NOT_FOUND,
    OUTCOME_UNKNOWN,
    UNAVAILABLE,
    UNSUPPORTED,
    Instance,
    RpcError,
    message,
    route,
    run,
)

VERSION = "0.1.0"
SECRET = "application-key"
# Mireds a light accepts when it does not report its own range (6500 K-2000 K).
DEFAULT_CT_RANGE = (153, 500)
# Increase/decrease color temperature move this fraction of the light's range.
CT_STEPS = 10
# How long an inventory read stays fresh for routes/enumerate.
INVENTORY_TTL = 1.0


def native_id(light_id: str, light: Dict[str, Any]) -> str:
    """A route-safe, stable ID: the unique ID lower-cased with separators as '-'."""
    unique = re.sub(r"[^a-z0-9]+", "-", str(light.get("uniqueid") or "").lower()).strip("-")[:63].strip("-")
    return unique or f"light-{light_id}"


def percent(bri: Any) -> int:
    return max(0, min(100, round(int(bri) * 100 / 254)))


def to_bri(pct: float) -> int:
    return max(1, min(254, round(pct * 254 / 100)))


def ct_range(light: Dict[str, Any]) -> Tuple[int, int]:
    ct = ((light.get("capabilities") or {}).get("control") or {}).get("ct") or {}
    low, high = ct.get("min"), ct.get("max")
    if isinstance(low, int) and isinstance(high, int) and 0 < low < high:
        return low, high
    return DEFAULT_CT_RANGE


def clamp_ct(light: Dict[str, Any], mired: float) -> int:
    low, high = ct_range(light)
    return max(low, min(high, round(mired)))


def relative_ct(light: Dict[str, Any], mired: int) -> int:
    """0 is the warmest setting (most mireds), 100 the coolest."""
    low, high = ct_range(light)
    return max(0, min(100, round((high - mired) * 100 / (high - low))))


def interfaces(light: Dict[str, Any]) -> Dict[str, str]:
    state = light.get("state") or {}
    result = {"power": "1.0"}
    if "bri" in state:
        result["brightness"] = "1.0"
    if "hue" in state and "sat" in state:
        result["color"] = "1.0"
    if "ct" in state:
        result["color-temperature"] = "1.0"
    return result


def attributes(light: Dict[str, Any]) -> Dict[str, Any]:
    state = light.get("state") or {}
    attrs: Dict[str, Any] = {"power": {"value": "ON" if state.get("on") else "OFF"}}
    if "bri" in state:
        attrs["brightness"] = {"value": percent(state["bri"])}
    if "hue" in state and "sat" in state:
        attrs["color"] = {
            "color": {
                "hue": round(int(state["hue"]) * 360 / 65535, 1),
                "saturation": round(int(state["sat"]) * 100 / 254, 1),
                "brightness": percent(state.get("bri", 254)),
            }
        }
    if "ct" in state:
        mired = int(state["ct"])
        attrs["color-temperature-in-kelvin"] = {"value": round(1_000_000 / mired)}
        attrs["relative-color-temperature"] = {"value": relative_ct(light, mired)}
    return attrs


def number(body: Dict[str, Any], key: str, low: float, high: float) -> float:
    value = body.get(key)
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not low <= value <= high:
        raise RpcError(INVALID_PARAMS, f"{key} must be a number from {low:g} to {high:g}")
    return float(value)


def body_of(msg: Dict[str, Any]) -> Dict[str, Any]:
    body = msg.get("body")
    return body if isinstance(body, dict) else {}


class Hue(Instance):
    def __init__(self) -> None:
        self.ctx: Any = None
        self.bridge: Optional[Bridge] = None
        self.lights: Dict[str, Tuple[str, Dict[str, Any]]] = {}  # native ID -> (bridge light ID, light)
        self.fetched_at = 0.0
        self.revision = 1
        self.poller: Optional["asyncio.Task[None]"] = None
        self.poll_error: Optional[str] = None  # why the last poll failed

    async def start(self, ctx, config):
        self.ctx = ctx
        host = config.get("bridge_host")
        if not isinstance(host, str) or not host.strip():
            raise RpcError(INVALID_CONFIG, "bridge_host is required: the Hue bridge's address on your network")
        try:
            key = await ctx.secret(SECRET)
        except RpcError as e:
            if e.code != NOT_FOUND:
                raise
            raise RpcError(
                INVALID_CONFIG,
                f"no Hue application key for instance {ctx.instance_id!r}: press the bridge's link button, run "
                f"`python pair.py {host}` from the plugin directory, and store the key with "
                f"`portos secrets set {ctx.instance_id} {SECRET}`",
            ) from None
        self.bridge = Bridge(host.strip(), key, config.get("request_timeout_ms", 5000) / 1000)
        await self.refresh()
        interval = config.get("poll_interval_ms", 10000) / 1000
        if interval > 0:
            self.poller = asyncio.ensure_future(self.poll(interval))

    async def health(self):
        """Degraded while polling the bridge fails, so `portos instances
        list` shows why the lights stopped updating."""
        if self.poll_error is not None:
            return {"status": "degraded", "detail": self.poll_error}
        return {"status": "ok"}

    async def stop(self):
        if self.poller is not None:
            self.poller.cancel()
            self.poller = None

    async def call(self, fn, *args):
        return await asyncio.to_thread(fn, *args)

    async def refresh(self) -> bool:
        """Reads every light from the bridge. True when the inventory changed."""
        assert self.bridge is not None
        try:
            lights = await self.call(self.bridge.lights)
        except BridgeError as e:
            raise read_error(e) from None
        fresh: Dict[str, Tuple[str, Dict[str, Any]]] = {}
        for light_id in sorted(lights, key=lambda i: (len(i), i)):
            light = lights[light_id]
            if isinstance(light, dict):
                fresh.setdefault(native_id(light_id, light), (light_id, light))
        changed = list(fresh) != list(self.lights) or any(
            fresh[n][1].get("name") != self.lights[n][1].get("name") or interfaces(fresh[n][1]) != interfaces(self.lights[n][1])
            for n in fresh
        )
        self.lights = fresh
        self.fetched_at = time.monotonic()
        return changed

    async def poll(self, interval: float) -> None:
        """Picks up changes made elsewhere (the Hue app, a wall switch)."""
        while True:
            await asyncio.sleep(interval)
            before = {n: attributes(light) for n, (_, light) in self.lights.items()}
            try:
                changed = await self.refresh()
            except RpcError as e:
                if self.poll_error != e.message:
                    print(f"philips-hue: poll failed: {e.message}", file=sys.stderr)
                self.poll_error = e.message
                continue
            self.poll_error = None
            if changed:
                self.routes_revision += 1
                await self.ctx.routes_changed(self.routes_revision)
            for n, (_, light) in self.lights.items():
                now = attributes(light)
                if n in before and before[n] != now:
                    self.revision += 1
                    await self.ctx.publish_attributes(n, self.revision, now)

    async def enumerate_routes(self):
        if time.monotonic() - self.fetched_at > INVENTORY_TTL:
            await self.refresh()
        return [
            route(
                n,
                str(light.get("name") or n),
                interfaces(light),
                attributes=attributes(light),
                availability="ready" if (light.get("state") or {}).get("reachable", True) else "unavailable",
                ontological_types=["LIGHT"],
            )
            for n, (_, light) in self.lights.items()
        ]

    async def find(self, native: str) -> Tuple[str, Dict[str, Any]]:
        if native not in self.lights:
            await self.refresh()
        if native not in self.lights:
            raise RpcError(NOT_FOUND, f"the Hue bridge has no light {native!r}")
        return self.lights[native]

    async def read(self, native: str) -> Tuple[str, Dict[str, Any]]:
        """The light's current state, read from the bridge."""
        assert self.bridge is not None
        light_id, _ = await self.find(native)
        try:
            light = await self.call(self.bridge.light, light_id)
        except BridgeError as e:
            raise read_error(e) from None
        self.lights[native] = (light_id, light)
        return light_id, light

    async def query_attributes(self, native_id, names):
        _, light = await self.read(native_id)
        return attributes(light)

    async def change(self, native: str, state: Dict[str, Any]) -> None:
        """Sends a state change, then reports the light's new attributes."""
        assert self.bridge is not None
        light_id, _ = await self.find(native)
        try:
            await self.call(self.bridge.set_state, light_id, state)
        except BridgeError as e:
            raise command_error(e) from None
        try:
            _, light = await self.read(native)
        except RpcError:
            return  # The change succeeded; the next poll or query reports it.
        self.revision += 1
        await self.ctx.publish_attributes(native, self.revision, attributes(light))

    async def require(self, native: str, interface: str) -> Dict[str, Any]:
        _, light = await self.find(native)
        if interface not in interfaces(light):
            raise RpcError(UNSUPPORTED, f"{light.get('name') or native} does not support {interface}")
        return light

    @message("power/turn-on")
    async def turn_on(self, native, msg):
        await self.change(native, {"on": True})

    @message("power/turn-off")
    async def turn_off(self, native, msg):
        await self.change(native, {"on": False})

    async def set_percent(self, native: str, pct: float) -> None:
        await self.change(native, {"on": False} if pct <= 0 else {"on": True, "bri": to_bri(pct)})

    @message("brightness/set-brightness")
    async def set_brightness(self, native, msg):
        pct = number(body_of(msg), "brightness", 0, 100)
        await self.require(native, "brightness")
        await self.set_percent(native, pct)

    @message("brightness/adjust-brightness")
    async def adjust_brightness(self, native, msg):
        delta = number(body_of(msg), "brightnessDelta", -100, 100)
        await self.require(native, "brightness")
        _, light = await self.read(native)
        state = light.get("state") or {}
        current = percent(state.get("bri", 0)) if state.get("on") else 0
        await self.set_percent(native, max(0, min(100, current + delta)))

    @message("color/set-color")
    async def set_color(self, native, msg):
        color = body_of(msg).get("color")
        if not isinstance(color, dict):
            raise RpcError(INVALID_PARAMS, "color is required: {hue, saturation, brightness}")
        hue = number(color, "hue", 0, 360)
        sat = number(color, "saturation", 0, 100)
        bri = number(color, "brightness", 0, 100)
        await self.require(native, "color")
        if bri <= 0:
            await self.change(native, {"on": False})
        else:
            await self.change(native, {"on": True, "hue": round(hue * 65535 / 360), "sat": round(sat * 254 / 100), "bri": to_bri(bri)})

    @message("color-temperature/set-color-temperature")
    async def set_color_temperature(self, native, msg):
        kelvin = number(body_of(msg), "colorTemperatureInKelvin", 1000, 20000)
        light = await self.require(native, "color-temperature")
        await self.change(native, {"on": True, "ct": clamp_ct(light, 1_000_000 / kelvin)})

    @message("color-temperature/set-relative-color-temperature")
    async def set_relative_color_temperature(self, native, msg):
        pct = number(body_of(msg), "percent", 0, 100)
        light = await self.require(native, "color-temperature")
        low, high = ct_range(light)
        await self.change(native, {"on": True, "ct": clamp_ct(light, high - (high - low) * pct / 100)})

    async def step_ct(self, native: str, cooler: bool) -> None:
        await self.require(native, "color-temperature")
        _, light = await self.read(native)
        low, high = ct_range(light)
        step = max(1, round((high - low) / CT_STEPS))
        mired = int((light.get("state") or {}).get("ct", high))
        await self.change(native, {"on": True, "ct": clamp_ct(light, mired - step if cooler else mired + step)})

    @message("color-temperature/increase-color-temperature")
    async def increase_color_temperature(self, native, msg):
        await self.step_ct(native, cooler=True)

    @message("color-temperature/decrease-color-temperature")
    async def decrease_color_temperature(self, native, msg):
        await self.step_ct(native, cooler=False)


def read_error(e: BridgeError) -> RpcError:
    """A failed read changed nothing."""
    if e.hue_type == UNAUTHORIZED:
        return RpcError(DENIED, "the Hue bridge rejected the application key; pair again", reason="UNAUTHORIZED")
    if e.hue_type == RESOURCE_NOT_AVAILABLE:
        return RpcError(NOT_FOUND, e.message)
    return RpcError(UNAVAILABLE, e.message, reason="BRIDGE_UNREACHABLE" if not e.sent else None)


def command_error(e: BridgeError) -> RpcError:
    """A failed command: unknown outcome whenever the light may have changed."""
    if e.applied or (e.sent and e.hue_type is None):
        return RpcError(OUTCOME_UNKNOWN, f"{e.message}; the light may have changed", reason="PARTIAL" if e.applied else None)
    return read_error(e)


if __name__ == "__main__":
    run(Hue(), VERSION)
