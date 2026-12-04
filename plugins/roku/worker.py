"""Roku: each Roku device on the local network (a Roku TV, a streaming stick
or box, a Roku soundbar) becomes a Port OS device with the canonical
application-launcher and media-player interfaces, and, on a Roku TV, power
and speaker.

Local only: devices are found with SSDP and controlled over Roku's External
Control Protocol (ECP, HTTP on port 8060) on the LAN; nothing goes to Roku.
Config: ``hosts`` (optional addresses; when absent, devices are
discovered), ``discovery_timeout_ms``, ``request_timeout_ms``,
``poll_interval_ms`` (0 turns polling off).

A device's native ID is its serial number, so it survives the device
changing its IP address or name.
"""

import asyncio
import re
import sys
import urllib.parse
from typing import Any, Dict, List, Optional, Tuple

import roku_discovery
import roku_ecp
from portos_sdk import (
    CONFLICT,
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
    neighbor_mac,
    route,
    run,
)
from roku_ecp import EcpError

VERSION = "0.1.0"
# The catalog vendor of the apps a Roku launches: Roku's own channel store.
# Roku has no Matter catalog vendor ID, so its app IDs are under 0.
CATALOG_VENDOR_ID = 0
# ECP media-player state -> Port OS playback-state; anything else is STOPPED.
PLAYBACK = {"play": "PLAYING", "pause": "PAUSED", "buffer": "LOADING", "buffering": "LOADING", "open": "LOADING", "startup": "LOADING"}
# Model names of Roku audio devices, which have a volume but no screen.
AUDIO_MODELS = ("soundbar", "streambar", "speaker", "audio")
# One VolumeUp or VolumeDown press moves the volume about one step.
MAX_PRESSES = 20
LIMITED_HELP = (
    "the device's \"Control by mobile apps\" setting refuses commands; on the Roku, set Settings > System > "
    "Advanced system settings > Control by mobile apps > Network access to Permissive (or Enabled)"
)
HOST = re.compile(r"^[A-Za-z0-9.\-]+(:\d{1,5})?$|^\[[0-9A-Fa-f:.]+\](:\d{1,5})?$")


class Device:
    def __init__(self, native: str, host: str, port: int, info: Optional[Dict[str, str]] = None) -> None:
        self.native = native
        self.host = host
        self.port = port
        self.info: Dict[str, str] = dict(info or {})  # last device-info read
        self.state: Optional[Dict[str, Any]] = None  # last read; None while unreachable
        self.limited = False  # the device refused a command with 403
        self.mac: Optional[str] = None  # from this computer's neighbor table

    @property
    def name(self) -> str:
        return self.info.get("user-device-name") or self.info.get("friendly-device-name") or self.host

    @property
    def is_tv(self) -> bool:
        return self.info.get("is-tv", "").lower() == "true"

    @property
    def is_audio(self) -> bool:
        model = self.info.get("model-name", "").lower()
        return not self.is_tv and any(word in model for word in AUDIO_MODELS)


def route_safe(text: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")[:63].strip("-")


def split_host(text: str) -> Tuple[str, int]:
    host, sep, port = text.strip().rpartition(":")
    if sep and port.isdigit() and host and not host.endswith(":"):
        return host.strip("[]"), int(port)
    return text.strip().strip("[]"), roku_ecp.DEFAULT_PORT


def identify(host: str, port: int, timeout: float) -> Device:
    """A configured device's serial number and details from its
    device-info. A device that does not answer is named by address."""
    try:
        info = roku_ecp.device_info(host, port, timeout)
    except EcpError:
        info = {}
    native = route_safe(info.get("serial-number", ""))
    return Device(native or route_safe(f"host-{host}-{port}"), host, port, info)


def ontological_types(device: Device) -> List[str]:
    """A Roku TV is a TELEVISION, a Roku soundbar or speaker a SPEAKER, and
    a stick or box plugged into a screen a STREAMING_DEVICE."""
    if device.is_tv:
        return ["TELEVISION"]
    if device.is_audio:
        return ["SPEAKER"]
    return ["STREAMING_DEVICE"]


def has_speaker(device: Device) -> bool:
    """Volume keys work on a Roku TV and a Roku audio device. A stick or box
    has no volume of its own (its remote sets the TV's over HDMI-CEC or
    infrared, which ECP cannot reach)."""
    return device.is_tv or device.is_audio


def interfaces(device: Device) -> Dict[str, str]:
    result = {"application-launcher": "1.0", "media-player": "1.0"}
    if device.is_tv:
        result["power"] = "1.0"
    if has_speaker(device):
        result["speaker"] = "1.0"
    return result


def playback(media: Optional[Dict[str, Any]]) -> str:
    return PLAYBACK.get(str((media or {}).get("state")), "STOPPED")


def app_ref(app_id: str) -> Dict[str, Any]:
    return {"catalogVendorId": CATALOG_VENDOR_ID, "applicationId": app_id}


def attributes(device: Device) -> Dict[str, Any]:
    state = device.state
    if state is None:
        return {}
    attrs: Dict[str, Any] = {}
    media, active, installed = state.get("media"), state.get("active"), state.get("apps")
    if media is not None:
        playing = playback(media)
        attrs["playback-state"] = {"value": playing}
        now: Dict[str, Any] = {"active": playing != "STOPPED"}
        if playing != "STOPPED":
            app_id = media.get("appId") or (active or {}).get("id")
            name = media.get("appName") or (active or {}).get("name")
            if app_id:
                now["appId"] = str(app_id)
            if name:
                now["name"] = str(name)
            if isinstance(media.get("positionMs"), int):
                now["positionMs"] = media["positionMs"]
        attrs["now-playing"] = now
    if installed is not None:
        attrs["application-list"] = {"applications": [app_ref(app["id"]) for app in installed]}
    if active is not None:
        attrs["current-application"] = app_ref(active["id"]) if active else {}
    if device.is_tv:
        # PowerOn is on; DisplayOff (screen off, still on the network),
        # Standby and anything else is off.
        attrs["power"] = {"value": "ON" if device.info.get("power-mode") == "PowerOn" else "OFF"}
    return attrs


def device_route(native: str, device: Device) -> Dict[str, Any]:
    """The route for one device, with the vendor and model its device-info
    reports (a Roku TV's vendor is the TV's brand). Its MAC addresses are
    the Wi-Fi and Ethernet ones device-info reports and the one this
    computer's neighbor table holds for it (the SDK keeps each once)."""
    return route(
        native,
        device.name,
        interfaces(device),
        attributes=attributes(device),
        availability="ready" if device.state is not None else "unavailable",
        ontological_types=ontological_types(device),
        manufacturer=device.info.get("vendor-name") or None,
        model=device.info.get("model-name") or None,
        mac_addresses=[device.info.get("wifi-mac"), device.info.get("ethernet-mac"), device.mac],
    )


def look_up_mac(device: Device) -> None:
    """Reads the device's MAC from this computer's neighbor table, keeping
    the one known when the table has none now. Blocking."""
    device.mac = neighbor_mac(device.host) or device.mac


def number(body: Dict[str, Any], key: str, low: float, high: float) -> float:
    value = body.get(key)
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise RpcError(INVALID_PARAMS, f"{key} must be a number")
    if value < low or value > high:
        raise RpcError(INVALID_PARAMS, f"{key} must be from {low:g} to {high:g}")
    return float(value)


def body_of(msg: Dict[str, Any]) -> Dict[str, Any]:
    body = msg.get("body")
    return body if isinstance(body, dict) else {}


def application(body: Dict[str, Any]) -> str:
    """The app ID of a launch-application or stop-application body, which
    names an app by ``catalogVendorId`` and ``applicationId``."""
    vendor = body.get("catalogVendorId")
    if isinstance(vendor, bool) or not isinstance(vendor, int):
        raise RpcError(INVALID_PARAMS, f"catalogVendorId must be {CATALOG_VENDOR_ID}, as application-list reports")
    if vendor != CATALOG_VENDOR_ID:
        raise RpcError(INVALID_PARAMS, f"catalogVendorId must be {CATALOG_VENDOR_ID}: Roku apps are in Roku's own catalog")
    app_id = body.get("applicationId")
    if not isinstance(app_id, str) or not roku_ecp.APP_ID.match(app_id):
        raise RpcError(INVALID_PARAMS, "applicationId must be a Roku app ID from application-list, such as \"12\"")
    return app_id


def launch_params(body: Dict[str, Any]) -> List[Tuple[str, str]]:
    """``data`` of launch-application: launch parameters for deep linking,
    as a URL query string such as ``contentId=abc&mediaType=movie``."""
    data = body.get("data")
    if data is None or data == "":
        return []
    if not isinstance(data, str) or len(data) > 2048:
        raise RpcError(INVALID_PARAMS, "data must be launch parameters of at most 2048 characters, such as \"contentId=abc&mediaType=movie\"")
    try:
        params = urllib.parse.parse_qsl(data, keep_blank_values=True, strict_parsing=True)
    except ValueError:
        raise RpcError(INVALID_PARAMS, "data must be launch parameters in the form \"contentId=abc&mediaType=movie\"") from None
    if any(not key for key, _ in params):
        raise RpcError(INVALID_PARAMS, "every launch parameter in data needs a name")
    return params


class Roku(Instance):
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
        if hosts is not None and (not isinstance(hosts, list) or not all(isinstance(h, str) and HOST.match(h.strip()) for h in hosts)):
            raise RpcError(INVALID_CONFIG, "hosts must be a list of addresses, such as [\"192.168.1.40\"] or [\"192.168.1.40:8060\"]")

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
        limited = [d.name for d in self.devices.values() if d.limited]
        if limited:
            return {"status": "degraded", "detail": f"{', '.join(limited)}: {LIMITED_HELP}"}
        return {"status": "ok"}

    async def call(self, fn, *args, **kwargs):
        return await asyncio.to_thread(fn, *args, **kwargs)

    async def find_devices(self) -> Dict[str, Device]:
        known = {(d.host, d.port): d for d in self.devices.values()}
        if self.hosts is not None:
            targets = [(host, port, "") for host, port in self.hosts]
        else:
            answers = await self.call(roku_discovery.discover, self.discovery_timeout)
            targets = [(str(a["address"]), int(a["port"]), str(a["id"])) for a in answers]  # type: ignore[call-overload]
        async def one(host: str, port: int, serial: str) -> Device:
            old = known.get((host, port))
            if serial:
                # SSDP gave the serial number; device-info is read next.
                native = route_safe(serial)
                return Device(native, host, port, old.info if old is not None and old.native == native else None)
            if old is not None and old.info:
                return Device(old.native, host, port, old.info)
            return await self.call(identify, host, port, self.timeout)  # type: ignore[no-any-return]

        devices: Dict[str, Device] = {}
        # Together, so devices that do not answer cost one timeout, not one each.
        for device in await asyncio.gather(*(one(*target) for target in targets)):
            devices.setdefault(device.native, device)
        return devices

    async def refresh(self) -> None:
        """Looks for devices, then reads each one's state."""
        found = await self.find_devices()
        if self.hosts is None:
            # SSDP answers can be lost, so a device that did not answer this
            # time is kept; reading it shows whether it is still there.
            found = dict(self.devices, **found)
        self.problem = None if found else "no Roku device answered on the local network"
        for native, device in found.items():
            known = self.devices.get(native)
            if known is not None and known is not device:
                device.state, device.limited, device.mac = known.state, known.limited, known.mac
                device.info = device.info or known.info
        await asyncio.gather(*(self.call(look_up_mac, d) for d in found.values()))
        self.devices = found
        await asyncio.gather(*(self.read(n, quiet=True) for n in list(self.devices)))

    async def read(self, native: str, quiet: bool = False) -> Device:
        """Reads the device's state; while it cannot be reached its state
        is None (or, with ``quiet``, the error is not raised)."""
        device = await self.find(native)
        try:
            state = await self.call(roku_ecp.read_state, device.host, device.port, self.timeout)
        except EcpError as e:
            device.state = None
            if e.status == 403:
                device.limited = True
            if not quiet:
                raise ecp_error(device, e) from None
            return device
        device.info = state.pop("info")
        device.state = state
        return device

    def snapshot(self) -> Dict[str, Tuple[Dict[str, Any], Dict[str, Any]]]:
        """Each route without and with its attributes, to see what changed."""
        result = {}
        for n, d in self.devices.items():
            r = device_route(n, d)
            attrs = r.pop("attributes", {})
            result[n] = (r, attrs)
        return result

    async def poll(self, interval: float) -> None:
        """Picks up devices coming and going, and changes made elsewhere
        (the remote, the Roku app on a phone)."""
        while True:
            await asyncio.sleep(interval)
            before = self.snapshot()
            try:
                await self.refresh()
            except Exception as e:  # noqa: BLE001 - keep polling whatever one round hit
                print(f"roku: poll failed: {e}", file=sys.stderr)
                continue
            now = self.snapshot()
            if list(before) != list(now) or any(before[n][0] != now[n][0] for n in now if n in before):
                self.routes_revision += 1
                await self.ctx.routes_changed(self.routes_revision)
            for n, (_, attrs) in now.items():
                if n in before and before[n][1] != attrs and attrs:
                    self.revision += 1
                    await self.ctx.publish_attributes(n, self.revision, attrs)

    async def enumerate_routes(self):
        return [device_route(n, d) for n, d in self.devices.items()]

    async def find(self, native: str) -> Device:
        if native not in self.devices:
            await self.refresh()
        if native not in self.devices:
            raise RpcError(NOT_FOUND, f"no Roku device {native!r} on the local network")
        return self.devices[native]

    async def query_attributes(self, native_id, names):
        return attributes(await self.read(native_id))

    async def command(self, native: str, fn, *args) -> None:
        """Runs a command, then reports the device's new attributes."""
        device = await self.find(native)
        try:
            await self.call(fn, device.host, device.port, self.timeout, *args)
        except EcpError as e:
            if e.status == 403:
                device.limited = True
            raise ecp_error(device, e) from None
        device.limited = False
        try:
            await self.read(native)
        except RpcError:
            return  # The command succeeded; the next poll or query reports it.
        self.revision += 1
        await self.ctx.publish_attributes(native, self.revision, attributes(device))

    # application-launcher

    @message("application-launcher/launch-application")
    async def launch_application(self, native, msg):
        body = body_of(msg)
        app_id, params = application(body), launch_params(body)
        device = await self.read(native)
        installed = (device.state or {}).get("apps")
        if installed is not None and app_id not in {app["id"] for app in installed}:
            raise RpcError(NOT_FOUND, f"{device.name} has no app {app_id!r}; application-list has the installed apps")
        await self.command(native, roku_ecp.launch, app_id, params)

    @message("application-launcher/stop-application")
    async def stop_application(self, native, msg):
        app_id = application(body_of(msg))
        device = await self.read(native)
        active = (device.state or {}).get("active")
        if active is not None and active.get("id") != app_id:
            return  # Not in front, so there is nothing to close.
        # ECP cannot close an app; Home leaves it, which closes it.
        await self.command(native, roku_ecp.keypress, "Home")

    # media-player

    async def transport(self, native: str, want: Optional[str], key: str) -> None:
        """Sends ``key`` if something is playing. With ``want``, Play is a
        toggle, so it is sent only when the player is not in that state yet."""
        device = await self.read(native)
        media = (device.state or {}).get("media")
        if media is None:
            raise RpcError(UNSUPPORTED, f"{device.name} does not report what it plays")
        state = playback(media)
        if state == "STOPPED":
            raise RpcError(CONFLICT, f"nothing is playing on {device.name}", reason="NO_MEDIA_SESSION")
        if want == "PLAYING" and state in ("PLAYING", "LOADING"):
            return
        if want == "PAUSED" and state == "PAUSED":
            return
        await self.command(native, roku_ecp.keypress, key)

    @message("media-player/play")
    async def play(self, native, msg):
        await self.transport(native, "PLAYING", "Play")

    @message("media-player/pause")
    async def pause(self, native, msg):
        await self.transport(native, "PAUSED", "Play")

    @message("media-player/rewind")
    async def rewind(self, native, msg):
        await self.transport(native, None, "Rev")

    @message("media-player/fast-forward")
    async def fast_forward(self, native, msg):
        await self.transport(native, None, "Fwd")

    # speaker

    async def speaker(self, native: str) -> Device:
        device = await self.find(native)
        if not has_speaker(device):
            raise RpcError(UNSUPPORTED, f"{device.name} has no volume of its own")
        return device

    @message("speaker/adjust-volume")
    async def adjust_volume(self, native, msg):
        delta = number(body_of(msg), "volumeDelta", -100, 100)
        await self.speaker(native)
        presses = min(MAX_PRESSES, max(1, round(abs(delta)))) if delta else 0
        if presses:
            await self.command(native, roku_ecp.keypress, "VolumeUp" if delta > 0 else "VolumeDown", presses)

    @message("speaker/set-volume")
    async def set_volume(self, native, msg):
        await self.speaker(native)
        raise RpcError(UNSUPPORTED, "a Roku does not report its volume, so it can only be adjusted (adjust-volume)")

    @message("speaker/set-mute")
    async def set_mute(self, native, msg):
        await self.speaker(native)
        raise RpcError(UNSUPPORTED, "a Roku's mute key is a toggle and the device does not report whether it is muted")

    # power

    async def power(self, native: str, key: str) -> None:
        device = await self.find(native)
        if not device.is_tv:
            raise RpcError(UNSUPPORTED, f"{device.name} is not a Roku TV and has no power control")
        await self.command(native, roku_ecp.keypress, key)

    @message("power/turn-on")
    async def turn_on(self, native, msg):
        await self.power(native, "PowerOn")

    @message("power/turn-off")
    async def turn_off(self, native, msg):
        await self.power(native, "PowerOff")


def ecp_error(device: Device, e: EcpError) -> RpcError:
    """A failed call: unknown outcome whenever the device may have acted on it."""
    if e.status == 403:
        return RpcError(DENIED, f"{device.name}: {e.message}: {LIMITED_HELP}", reason="ECP_LIMITED")
    if e.status == 404:
        return RpcError(NOT_FOUND, f"{device.name}: {e.message}")
    if e.status is not None:
        return RpcError(UNAVAILABLE, f"{device.name}: {e.message}", reason="DEVICE_REFUSED")
    if e.sent:
        return RpcError(OUTCOME_UNKNOWN, f"{device.name}: {e.message}; the device may have acted on it")
    return RpcError(UNAVAILABLE, f"{device.name}: {e.message}", reason="DEVICE_UNREACHABLE")


if __name__ == "__main__":
    run(Roku(), VERSION)
