"""AirPlay: each AirPlay receiver on the local network (an Apple TV, a
HomePod, an AirPlay speaker such as a Sonos, a TV with AirPlay, a Fire TV, a
Mac) becomes a Port OS device that reports whether it can be reached, with
its name, manufacturer and model.

Discovery and reachability only. Controlling an AirPlay 2 receiver (volume,
playback) needs HomeKit pairing (SRP-6a, Ed25519, X25519) and a session
encrypted with ChaCha20-Poly1305, which this standard-library plugin does
not do, so the plugin offers no messages.

Local only: receivers are found with mDNS (``_airplay._tcp.local``) and
described by their ``GET /info``; nothing leaves the local network. Config:
``hosts`` (optional addresses; when absent, receivers are discovered),
``discovery_timeout_ms``, ``request_timeout_ms``, ``poll_interval_ms`` (0
turns polling off).

A receiver's native ID is its AirPlay device ID (a MAC-like string), so it
survives the receiver changing its IP address or name.
"""

import asyncio
import re
import sys
from typing import Any, Dict, List, Optional, Tuple

import airplay_discovery
from airplay_discovery import InfoError
from portos_sdk import INVALID_CONFIG, NOT_FOUND, UNAVAILABLE, Instance, RpcError, neighbor_mac, route, run

VERSION = "0.1.0"
MAX_ID = 128
MAX_TEXT = 200

# Model prefixes (lower case) of Apple's own receivers, which often name no
# manufacturer.
APPLE_MODELS = ("appletv", "audioaccessory", "macbook", "imac", "mac")
# Manufacturers whose AirPlay receivers are speakers, sound bars or AV
# receivers, and manufacturers whose AirPlay receivers are TVs.
SPEAKER_MAKERS = (
    "sonos", "bose", "bang & olufsen", "b&o", "bowers & wilkins", "bluesound", "denon", "marantz", "yamaha", "libratone",
    "harman", "jbl", "polk", "definitive technology", "naim", "devialet", "klipsch", "audio pro", "onkyo", "pioneer",
    "cambridge audio", "mcintosh", "ikea",
)  # fmt: skip
TV_MAKERS = (
    "tcl", "samsung", "lg", "sony", "vizio", "hisense", "philips", "panasonic", "toshiba", "sharp", "insignia",
    "westinghouse", "element", "hitachi", "jvc", "skyworth", "loewe", "metz",
)  # fmt: skip


class Device:
    def __init__(self, native: str, host: str, port: int, name: str, manufacturer: str = "", model: str = "") -> None:
        self.native = native
        self.host = host
        self.port = port
        self.name = name
        self.manufacturer = manufacturer
        self.model = model
        self.reachable: Optional[bool] = None  # None until checked
        # What /info said: a dict once read (empty when the receiver refused
        # it), None while it has not been read.
        self.info: Optional[Dict[str, str]] = None
        # Its AirPlay device ID: a MAC address on Apple's and some others'
        # receivers, made up on many others (the SDK keeps only real ones).
        self.device_id = ""
        self.mac: Optional[str] = None  # from this computer's neighbor table


def route_safe(text: str) -> str:
    """A native ID from a device ID such as ``AA:BB:CC:DD:EE:FF``: lower
    case, each run of other characters (``:``, ``/``, control characters)
    one ``-``, at most 128 characters."""
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")[:MAX_ID].strip("-")


def clean(value: Any) -> str:
    """A string the receiver reported, without control characters, trimmed
    to a sensible length; anything else is blank."""
    if not isinstance(value, str):
        return ""
    return re.sub(r"[\x00-\x1f\x7f]+", " ", value).strip()[:MAX_TEXT].strip()


def split_host(text: str) -> Tuple[str, int]:
    host, sep, port = text.strip().rpartition(":")
    if sep and port.isdigit() and host and not host.endswith(":"):
        return host.strip("[]"), int(port)
    return text.strip().strip("[]"), airplay_discovery.DEFAULT_PORT


def info_fields(info: Dict[str, Any]) -> Dict[str, str]:
    """The parts of ``/info`` the plugin uses."""
    return {k: clean(info.get(k)) for k in ("name", "manufacturer", "model", "deviceID")}


def describe(host: str, port: int, name: str, txt: Dict[str, str], info: Optional[Dict[str, str]]) -> Device:
    """A receiver from its mDNS instance name and TXT data and its /info:
    /info wins where it says something, TXT fills the gaps. Apple's own
    receivers often name no manufacturer; their model says it is Apple."""
    fields = info or {}
    device_id = clean(txt.get("deviceid")) or fields.get("deviceID", "")
    native = route_safe(device_id) or route_safe(f"host-{host}-{port}")
    model = fields.get("model") or clean(txt.get("model"))
    manufacturer = fields.get("manufacturer") or clean(txt.get("manufacturer"))
    if not manufacturer and model.lower().startswith(APPLE_MODELS):
        manufacturer = "Apple"
    device = Device(native, host, port, clean(name) or fields.get("name") or host, manufacturer, model)
    device.info = info
    device.device_id = device_id
    return device


def _made_by(manufacturer: str, makers: Tuple[str, ...]) -> bool:
    return any(manufacturer == m or manufacturer.startswith((m + " ", m + ",")) for m in makers)


def ontological_types(device: Device) -> List[str]:
    """What kind of device it is, from its model and manufacturer:

    - an Apple TV (``AppleTV...``) or Fire TV (``AFT...``, or Amazon) is a
      ``STREAMING_DEVICE``;
    - a HomePod (``AudioAccessory...``) is a ``SPEAKER``;
    - a Mac (``Mac...``, ``MacBook...``, ``iMac...``) is a ``COMPUTER``;
    - a speaker maker's receiver (Sonos, Bose, Denon, ...) is a ``SPEAKER``;
    - a Roku is a ``TELEVISION`` when its model says TV, else a
      ``STREAMING_DEVICE``;
    - a TV maker's receiver (TCL, Samsung, LG, Sony, Vizio, ...) or a model
      that says TV is a ``TELEVISION``;
    - anything else is a ``SPEAKER``, the commonest AirPlay receiver.
    """
    model = device.model.lower()
    maker = device.manufacturer.lower()
    if model.startswith("appletv"):
        return ["STREAMING_DEVICE"]
    if model.startswith("audioaccessory"):
        return ["SPEAKER"]
    if model.startswith(("mac", "imac")):
        return ["COMPUTER"]
    if model.startswith("aft") or _made_by(maker, ("amazon",)):
        return ["STREAMING_DEVICE"]
    if _made_by(maker, SPEAKER_MAKERS):
        return ["SPEAKER"]
    if _made_by(maker, ("roku",)):
        return ["TELEVISION"] if "tv" in model else ["STREAMING_DEVICE"]
    if _made_by(maker, TV_MAKERS) or "tv" in model:
        return ["TELEVISION"]
    return ["SPEAKER"]


def attributes(device: Device) -> Dict[str, Any]:
    return {"reachability": {"value": "OK" if device.reachable else "UNREACHABLE"}}


def device_route(native: str, device: Device) -> Dict[str, Any]:
    return route(
        native,
        device.name,
        {"connectivity": "1.0"},
        attributes=attributes(device),
        availability="ready" if device.reachable else "unavailable",
        ontological_types=ontological_types(device),
        manufacturer=device.manufacturer or None,
        model=device.model or None,
        mac_addresses=[device.device_id, device.mac],
    )


def look_up_mac(device: Device) -> None:
    """Reads the receiver's MAC from this computer's neighbor table,
    keeping the one known when the table has none now. Blocking."""
    device.mac = neighbor_mac(device.host) or device.mac


def identify(host: str, port: int, timeout: float, discovery_timeout: float) -> Optional[Device]:
    """A configured receiver, from its /info. When it refuses /info (a Mac,
    or a receiver that wants a password), it is asked for its mDNS records
    directly instead. None when it cannot be reached."""
    try:
        info = airplay_discovery.fetch_info(host, port, timeout)
    except InfoError as e:
        if e.status is None:
            return None
        answers = airplay_discovery.discover(discovery_timeout, address=(host, airplay_discovery.MDNS_PORT), first=True)
        mine = [a for a in answers if a["address"] == host] or (answers if len(answers) == 1 else [])
        if mine:
            device = describe(host, port, str(mine[0]["name"]), mine[0]["txt"], {})
        else:
            device = describe(host, port, "", {}, {})
        device.reachable = True
        return device
    device = describe(host, port, "", {}, info_fields(info))
    device.reachable = True
    return device


class AirPlay(Instance):
    def __init__(self) -> None:
        self.ctx: Any = None
        self.devices: Dict[str, Device] = {}
        self.hosts: Optional[List[Tuple[str, int]]] = None  # configured; None means discover
        self.discovery_timeout = 3.0
        self.timeout = 5.0
        self.revision = 1
        self.poller: Optional["asyncio.Task[None]"] = None
        self.problem: Optional[str] = None  # why the last look for receivers failed
        self.lock: Any = None  # an asyncio.Lock, made in start: on Python 3.9 it binds to the loop that exists when it is made

    async def validate_config(self, config):
        hosts = config.get("hosts")
        if hosts is not None and (not isinstance(hosts, list) or not all(isinstance(h, str) and h.strip() for h in hosts)):
            raise RpcError(INVALID_CONFIG, "hosts must be a list of addresses, such as [\"192.168.1.40\"]")

    async def start(self, ctx, config):
        self.ctx = ctx
        self.lock = asyncio.Lock()
        await self.validate_config(config)
        if config.get("hosts") is not None:
            self.hosts = [split_host(h) for h in config["hosts"]]
        self.discovery_timeout = config.get("discovery_timeout_ms", 3000) / 1000
        self.timeout = config.get("request_timeout_ms", 5000) / 1000
        async with self.lock:
            await self.refresh()
        interval = config.get("poll_interval_ms", 30000) / 1000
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

    async def configured(self) -> Dict[str, Device]:
        """The configured receivers, read again. One that cannot be reached
        keeps what it said last time (so its ID stays), marked unreachable."""
        found = await asyncio.gather(*(self.call(identify, h, p, self.timeout, self.discovery_timeout) for h, p in self.hosts or []))
        known = {(d.host, d.port): d for d in self.devices.values()}
        devices: Dict[str, Device] = {}
        for (host, port), device in zip(self.hosts or [], found):
            if device is None:
                device = known.get((host, port)) or describe(host, port, "", {}, None)
                device.reachable = False
            devices.setdefault(device.native, device)
        return devices

    async def discovered(self) -> Dict[str, Device]:
        """The receivers that answer mDNS. /info is read for a receiver seen
        for the first time or at a new address; otherwise what it said last
        time is reused."""
        answers = await self.call(airplay_discovery.discover, self.discovery_timeout)

        async def one(answer: Dict[str, Any]) -> Device:
            host, port, name, txt = str(answer["address"]), int(answer["port"]), str(answer["name"]), answer["txt"]
            native = describe(host, port, name, txt, None).native
            known = self.devices.get(native)
            if known is None and not txt.get("deviceid"):
                # No ID in TXT: the native ID came from /info last time.
                known = next((d for d in self.devices.values() if (d.host, d.port) == (host, port)), None)
            info = known.info if known is not None and (known.host, known.port) == (host, port) else None
            if info is None:
                try:
                    info = info_fields(await self.call(airplay_discovery.fetch_info, host, port, self.timeout))
                except InfoError as e:
                    # Refused (403: it wants pairing or a password): TXT says
                    # enough. Not reached: try again next time.
                    info = {} if e.status is not None else None
            return describe(host, port, name, txt, info)

        devices: Dict[str, Device] = {}
        for device in await asyncio.gather(*(one(a) for a in answers)):
            devices.setdefault(device.native, device)
        return devices

    async def check(self, device: Device) -> None:
        device.reachable = await self.call(airplay_discovery.reachable, device.host, device.port, self.timeout)

    async def refresh(self) -> None:
        """Looks for receivers, then checks that each one can be reached.
        Call with ``self.lock`` held."""
        if self.hosts is not None:
            found = await self.configured()
        else:
            found = await self.discovered()
            # mDNS answers are easily lost, so a receiver that did not answer
            # this time is kept; checking it shows whether it is still there.
            found = dict(self.devices, **found)
        self.problem = None if found else "no AirPlay receiver answered on the local network"
        for native, device in found.items():
            known = self.devices.get(native)
            if known is not None and known is not device:
                device.mac = known.mac
        self.devices = found
        await asyncio.gather(*(self.check(d) for d in found.values() if self.hosts is None or d.reachable is None))
        await asyncio.gather(*(self.call(look_up_mac, d) for d in found.values() if d.reachable))

    async def update(self, change=None) -> None:
        """Runs ``change`` (by default a refresh) and tells the host what it
        changed: the routes, and each receiver's reachability."""
        async with self.lock:
            before = {n: device_route(n, d) for n, d in self.devices.items()}
            await (change() if change is not None else self.refresh())
            after = {n: device_route(n, d) for n, d in self.devices.items()}
        bare = lambda routes: {n: {k: v for k, v in r.items() if k != "attributes"} for n, r in routes.items()}  # noqa: E731
        if bare(before) != bare(after):
            self.routes_revision += 1
            await self.ctx.routes_changed(self.routes_revision)
        for native, now in after.items():
            if native in before and before[native].get("attributes") != now.get("attributes"):
                self.revision += 1
                await self.ctx.publish_attributes(native, self.revision, now["attributes"])

    async def poll(self, interval: float) -> None:
        """Picks up receivers coming, going and becoming unreachable."""
        while True:
            await asyncio.sleep(interval)
            try:
                await self.update()
            except Exception as e:  # noqa: BLE001 - keep polling whatever one round hit
                print(f"airplay: poll failed: {e}", file=sys.stderr)

    async def enumerate_routes(self):
        return [device_route(n, d) for n, d in self.devices.items()]

    async def find(self, native: str) -> Device:
        if native not in self.devices:
            await self.update()
        if native not in self.devices:
            raise RpcError(NOT_FOUND, f"no AirPlay receiver {native!r} on the local network")
        return self.devices[native]

    async def query_attributes(self, native_id, names):
        device = await self.find(native_id)
        await self.update(lambda: self.check(device))
        if not device.reachable:
            raise RpcError(UNAVAILABLE, f"{device.name} cannot be reached", reason="DEVICE_UNREACHABLE")
        return attributes(device)


if __name__ == "__main__":
    run(AirPlay(), VERSION)
