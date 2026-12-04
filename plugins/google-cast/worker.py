"""Google Cast: each Cast device on the local network (a Chromecast, a TV
with Chromecast built in, a Cast speaker or speaker group) becomes a Port OS
device with the canonical speaker and media-player interfaces.

Local only: devices are found with mDNS and controlled over the Cast
protocol on the LAN; nothing goes to Google. Config: ``hosts`` (optional
addresses; when absent, devices are discovered), ``discovery_timeout_ms``,
``request_timeout_ms``, ``poll_interval_ms`` (0 turns polling off).

A device's native ID is its Cast ID, so it survives the device changing its
IP address or name.
"""

import asyncio
import json
import mimetypes
import re
import sys
import urllib.parse
import urllib.request
from typing import Any, Dict, List, Optional, Tuple

import cast_discovery
import castv2
from castv2 import CastError
from portos_sdk import (
    CONFLICT,
    INVALID_CONFIG,
    INVALID_PARAMS,
    NOT_FOUND,
    OUTCOME_UNKNOWN,
    UNAVAILABLE,
    UNSUPPORTED,
    Instance,
    RpcError,
    message,
    neighbor_mac,
    route,
    run,
)

VERSION = "0.1.0"
# Cast playerState -> Port OS playback-state.
PLAYBACK = {"PLAYING": "PLAYING", "PAUSED": "PAUSED", "BUFFERING": "LOADING", "LOADING": "LOADING", "IDLE": "STOPPED"}


# Cast capability bits (the mDNS ``ca`` field): the device has video out.
VIDEO_OUT = 0x1


class Device:
    def __init__(self, native: str, host: str, port: int, name: str, model: str = "", capabilities: int = 0) -> None:
        self.native = native
        self.host = host
        self.port = port
        self.name = name
        self.model = model
        self.capabilities = capabilities
        self.status: Optional[Dict[str, Any]] = None  # last read; None while unreachable
        self.mac: Optional[str] = None  # from this computer's neighbor table

    def same(self, other: "Device") -> bool:
        return (self.host, self.port, self.name, self.mac) == (other.host, other.port, other.name, other.mac)


def route_safe(text: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")[:63].strip("-")


def split_host(text: str) -> Tuple[str, int]:
    host, sep, port = text.strip().rpartition(":")
    if sep and port.isdigit() and host and not host.endswith(":"):
        return host.strip("[]"), int(port)
    return text.strip().strip("[]"), cast_discovery.DEFAULT_PORT


def identify(host: str, port: int, timeout: float) -> Device:
    """A configured device's Cast ID and name from its setup API (port
    8008). Devices without one (speaker groups) are named by address."""
    try:
        url = f"http://{host}:8008/setup/eureka_info?params=name,ssdp_udn"
        with urllib.request.urlopen(url, timeout=timeout) as reply:  # noqa: S310 - local device, fixed path
            info = json.loads(reply.read(65536))
        udn = str(info.get("ssdp_udn") or "").replace("-", "")
        if udn:
            return Device(route_safe(udn), host, port, str(info.get("name") or host))
    except (OSError, ValueError):
        pass
    return Device(route_safe(f"host-{host}-{port}"), host, port, host)


def ontological_types(device: Device) -> List[str]:
    """What kind of device it is, from its model and capabilities: a
    Chromecast or Google TV Streamer plugged into a screen, a TV with
    Chromecast built in (video out), or else a speaker. A device given by
    address (``hosts``) reports neither, so it is a speaker."""
    model = device.model.lower()
    if "audio" not in model and ("chromecast" in model or "streamer" in model):
        return ["STREAMING_DEVICE"]
    if device.capabilities & VIDEO_OUT:
        return ["TELEVISION"]
    return ["SPEAKER"]


def has_volume(device: Device) -> bool:
    volume = (device.status or {}).get("volume") or {}
    return volume.get("controlType") != "fixed"


def interfaces(device: Device) -> Dict[str, str]:
    result = {"media-player": "1.0"}
    if has_volume(device):
        result["speaker"] = "1.0"
    return result


def attributes(device: Device) -> Dict[str, Any]:
    status = device.status
    if status is None:
        return {}
    attrs: Dict[str, Any] = {}
    volume = status.get("volume") or {}
    if has_volume(device) and isinstance(volume.get("level"), (int, float)):
        attrs["volume"] = {"value": max(0, min(100, round(float(volume["level"]) * 100)))}
    if has_volume(device) and isinstance(volume.get("muted"), bool):
        attrs["muted"] = {"value": volume["muted"]}
    app, media = status.get("app"), status.get("media")
    state = PLAYBACK.get(str((media or {}).get("playerState")), "STOPPED") if media else "STOPPED"
    attrs["playback-state"] = {"value": state}
    now: Dict[str, Any] = {"active": app is not None}
    if app is not None:
        if app.get("appId"):
            now["appId"] = str(app["appId"])
        title = (((media or {}).get("media") or {}).get("metadata") or {}).get("title")
        name = title or app.get("displayName")
        if name:
            now["name"] = str(name)
        position = (media or {}).get("currentTime")
        if isinstance(position, (int, float)) and position >= 0:
            now["positionMs"] = int(position * 1000)
    attrs["now-playing"] = now
    return attrs


def device_route(native: str, device: Device) -> Dict[str, Any]:
    """The route for one device. Its model is the one mDNS gives (``md``);
    Cast says nothing about the manufacturer. Its MAC address is the one
    this computer's neighbor table holds for it: some devices, such as
    Google TVs, report all zeros for their own."""
    return route(
        native,
        device.name,
        interfaces(device),
        attributes=attributes(device),
        availability="ready" if device.status is not None else "unavailable",
        ontological_types=ontological_types(device),
        model=device.model or None,
        mac_addresses=[device.mac],
    )


def look_up_mac(device: Device) -> None:
    """Reads the device's MAC from this computer's neighbor table, keeping
    the one known when the table has none now. Blocking."""
    device.mac = neighbor_mac(device.host) or device.mac


def number(body: Dict[str, Any], key: str, low: Optional[float] = None, high: Optional[float] = None) -> float:
    value = body.get(key)
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise RpcError(INVALID_PARAMS, f"{key} must be a number")
    if (low is not None and value < low) or (high is not None and value > high):
        raise RpcError(INVALID_PARAMS, f"{key} must be from {low:g} to {high:g}")
    return float(value)


def body_of(msg: Dict[str, Any]) -> Dict[str, Any]:
    body = msg.get("body")
    return body if isinstance(body, dict) else {}


def media_for(body: Dict[str, Any]) -> Tuple[Dict[str, Any], float]:
    """The Cast media description for a play-uri body, and its start offset."""
    uri = body.get("uri")
    if not isinstance(uri, str) or not uri:
        raise RpcError(INVALID_PARAMS, "uri is required")
    parts = urllib.parse.urlsplit(uri)
    if parts.scheme != "https" or not parts.hostname:
        raise RpcError(INVALID_PARAMS, "uri must be a public https:// address")
    if parts.username or parts.password:
        raise RpcError(INVALID_PARAMS, "uri must not carry credentials")
    source = body.get("sourceType", "FILE")
    if source not in ("FILE", "LIVE_STREAM"):
        raise RpcError(INVALID_PARAMS, "sourceType must be FILE or LIVE_STREAM")
    offset = body.get("offsetInMilliseconds", 0)
    if isinstance(offset, bool) or not isinstance(offset, int) or offset < 0:
        raise RpcError(INVALID_PARAMS, "offsetInMilliseconds must be a whole number of milliseconds, 0 or more")
    content_type = mimetypes.guess_type(parts.path)[0] or "audio/mpeg"
    media: Dict[str, Any] = {
        "contentId": uri,
        "contentType": content_type,
        "streamType": "LIVE" if source == "LIVE_STREAM" else "BUFFERED",
        "metadata": {"metadataType": 0},
    }
    title = body.get("title")
    if isinstance(title, str) and title:
        media["metadata"]["title"] = title[:200]
    return media, offset / 1000


class Cast(Instance):
    def __init__(self) -> None:
        self.ctx: Any = None
        self.devices: Dict[str, Device] = {}
        self.hosts: Optional[List[Tuple[str, int]]] = None  # configured; None means discover
        self.discovery_timeout = 3.0
        self.timeout = 5.0
        self.revision = 1
        self.poller: Optional["asyncio.Task[None]"] = None
        self.problem: Optional[str] = None  # why the last look for devices failed

    async def validate_config(self, config):
        hosts = config.get("hosts")
        if hosts is not None and (not isinstance(hosts, list) or not all(isinstance(h, str) and h.strip() for h in hosts)):
            raise RpcError(INVALID_CONFIG, "hosts must be a list of addresses, such as [\"192.168.1.30\"]")

    async def start(self, ctx, config):
        self.ctx = ctx
        await self.validate_config(config)
        if config.get("hosts") is not None:
            self.hosts = [split_host(h) for h in config["hosts"]]
        self.discovery_timeout = config.get("discovery_timeout_ms", 3000) / 1000
        self.timeout = config.get("request_timeout_ms", 5000) / 1000
        await self.refresh()
        interval = config.get("poll_interval_ms", 15000) / 1000
        if interval > 0:
            self.poller = asyncio.ensure_future(self.poll(interval))

    async def stop(self):
        if self.poller is not None:
            self.poller.cancel()
            self.poller = None

    async def health(self):
        if self.problem is not None:
            return {"status": "degraded", "detail": self.problem}
        return {"status": "ok"}

    async def call(self, fn, *args, **kwargs):
        return await asyncio.to_thread(fn, *args, **kwargs)

    async def find_devices(self) -> Dict[str, Device]:
        if self.hosts is not None:
            found = [await self.call(identify, host, port, self.timeout) for host, port in self.hosts]
        else:
            answers = await self.call(cast_discovery.discover, self.discovery_timeout)
            found = [
                Device(route_safe(str(a["id"])) or route_safe(f"host-{a['address']}-{a['port']}"), str(a["address"]), int(a["port"]), str(a["name"]), str(a["model"]), int(a.get("capabilities") or 0))  # type: ignore[arg-type]
                for a in answers
            ]
        devices: Dict[str, Device] = {}
        for device in found:
            devices.setdefault(device.native, device)
        return devices

    async def refresh(self) -> bool:
        """Looks for devices, then reads each one's status. True when the
        set of devices or their names changed."""
        found = await self.find_devices()
        if self.hosts is None:
            # mDNS answers can be lost, so a device that did not answer this
            # time is kept; reading it shows whether it is still there.
            found = dict(self.devices, **found)
        self.problem = None if found else "no Cast device answered on the local network"
        for native, device in found.items():
            known = self.devices.get(native)
            if known is not None and known is not device:
                device.status, device.mac = known.status, known.mac
        await asyncio.gather(*(self.call(look_up_mac, d) for d in found.values()))
        changed = list(found) != list(self.devices) or any(not found[n].same(self.devices[n]) for n in found)
        self.devices = found
        await asyncio.gather(*(self.read(n, quiet=True) for n in list(self.devices)))
        return changed

    async def read(self, native: str, quiet: bool = False) -> Device:
        """Reads the device's status; while it cannot be reached its status
        is None (or, with ``quiet``, the error is not raised)."""
        device = await self.find(native)
        try:
            device.status = await self.call(castv2.read_status, device.host, device.port, self.timeout)
        except CastError as e:
            device.status = None
            if not quiet:
                raise RpcError(UNAVAILABLE, f"{device.name}: {e.message}", reason="DEVICE_UNREACHABLE") from None
        return device

    async def poll(self, interval: float) -> None:
        """Picks up devices coming and going, and changes made elsewhere
        (a remote, a phone)."""
        while True:
            await asyncio.sleep(interval)
            before = {n: (d.status is not None, interfaces(d), attributes(d)) for n, d in self.devices.items()}
            try:
                changed = await self.refresh()
            except Exception as e:  # noqa: BLE001 - keep polling whatever one round hit
                print(f"google-cast: poll failed: {e}", file=sys.stderr)
                continue
            now = {n: (d.status is not None, interfaces(d), attributes(d)) for n, d in self.devices.items()}
            if changed or any(n in before and before[n][:2] != now[n][:2] for n in now):
                self.routes_revision += 1
                await self.ctx.routes_changed(self.routes_revision)
            for n, (_, _, attrs) in now.items():
                if n in before and before[n][2] != attrs and attrs:
                    self.revision += 1
                    await self.ctx.publish_attributes(n, self.revision, attrs)

    async def enumerate_routes(self):
        return [device_route(n, d) for n, d in self.devices.items()]

    async def find(self, native: str) -> Device:
        if native not in self.devices:
            await self.refresh()
        if native not in self.devices:
            raise RpcError(NOT_FOUND, f"no Cast device {native!r} on the local network")
        return self.devices[native]

    async def query_attributes(self, native_id, names):
        return attributes(await self.read(native_id))

    async def command(self, native: str, fn, *args, **kwargs) -> Any:
        """Runs a command, then reports the device's new attributes."""
        device = await self.find(native)
        try:
            result = await self.call(fn, device.host, device.port, self.timeout, *args, **kwargs)
        except CastError as e:
            raise command_error(device, e) from None
        try:
            await self.read(native)
        except RpcError:
            return result  # The command succeeded; the next poll or query reports it.
        self.revision += 1
        await self.ctx.publish_attributes(native, self.revision, attributes(device))
        return result

    async def speaker(self, native: str) -> Device:
        device = await self.read(native)
        if not has_volume(device):
            raise RpcError(UNSUPPORTED, f"{device.name} has a fixed volume")
        return device

    @message("speaker/set-volume")
    async def set_volume(self, native, msg):
        volume = number(body_of(msg), "volume", 0, 100)
        await self.speaker(native)
        await self.command(native, castv2.set_volume, level=volume / 100)

    @message("speaker/adjust-volume")
    async def adjust_volume(self, native, msg):
        delta = number(body_of(msg), "volumeDelta", -100, 100)
        device = await self.speaker(native)
        level = float(((device.status or {}).get("volume") or {}).get("level") or 0.0)
        await self.command(native, castv2.set_volume, level=max(0.0, min(1.0, level + delta / 100)))

    @message("speaker/set-mute")
    async def set_mute(self, native, msg):
        mute = body_of(msg).get("mute")
        if not isinstance(mute, bool):
            raise RpcError(INVALID_PARAMS, "mute must be true or false")
        await self.speaker(native)
        await self.command(native, castv2.set_volume, muted=mute)

    async def transport(self, native: str, kind: str) -> None:
        if not await self.command(native, castv2.media_command, kind) and kind != "STOP":
            name = self.devices[native].name if native in self.devices else native
            raise RpcError(CONFLICT, f"nothing is playing on {name} that can be {'resumed' if kind == 'PLAY' else 'paused'}", reason="NO_MEDIA_SESSION")

    @message("media-player/play")
    async def play(self, native, msg):
        await self.transport(native, "PLAY")

    @message("media-player/pause")
    async def pause(self, native, msg):
        await self.transport(native, "PAUSE")

    @message("media-player/stop")
    async def stop_playback(self, native, msg):
        await self.transport(native, "STOP")

    @message("media-player/play-uri")
    async def play_uri(self, native, msg):
        media, offset = media_for(body_of(msg))
        await self.command(native, castv2.load, media, offset)


def command_error(device: Device, e: CastError) -> RpcError:
    """A failed command: unknown outcome whenever the device may have acted on it."""
    if e.refusal == "INVALID_PLAYER_STATE":
        return RpcError(CONFLICT, f"{device.name}: {e.message}", reason=e.refusal)
    if e.refusal is not None:
        return RpcError(UNAVAILABLE, f"{device.name}: {e.message}", reason=e.refusal)
    if e.sent:
        return RpcError(OUTCOME_UNKNOWN, f"{device.name}: {e.message}; the device may have acted on it")
    return RpcError(UNAVAILABLE, f"{device.name}: {e.message}", reason="DEVICE_UNREACHABLE")


if __name__ == "__main__":
    run(Cast(), VERSION)
