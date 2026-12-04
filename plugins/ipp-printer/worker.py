"""IPP printers: each network printer that speaks IPP (driverless printers
advertise ``_ipp._tcp``) becomes a read-only Port OS device that reports
its state and its supply (toner or ink) levels.

Read only: the only IPP operation sent is Get-Printer-Attributes. The
plugin never prints, cancels or changes anything. Local only: printers are
found with mDNS and read over IPP on the LAN. Config: ``hosts`` (optional
printer URIs or addresses; when absent, printers are discovered),
``discovery_timeout_ms``, ``request_timeout_ms``, ``poll_interval_ms``
(0 turns polling off).

A printer's native ID is its UUID, so it survives the printer changing its
IP address or name.
"""

import asyncio
import re
import sys
from typing import Any, Dict, List, Optional, Tuple

import ipp
import ipp_discovery
from ipp import IppError
from portos_sdk import INVALID_CONFIG, NOT_FOUND, UNAVAILABLE, Instance, RpcError, neighbor_mac, route, run

VERSION = "0.1.0"
# printer-state (RFC 8011 section 5.4.11).
STATES = {3: "idle", 4: "processing", 5: "stopped"}
# marker-levels below 0: -1 not available, -2 unknown, -3 some remaining.
CONTROL = re.compile(r"[\x00-\x20\x7f/:]+")


class Printer:
    """One printer: where it is, what mDNS or the configuration said about
    it, and what it reported when last read (``attrs``; None while it
    cannot be read, then ``error`` says why)."""

    def __init__(self, host: str, port: int, path: str, name: str = "", make_and_model: str = "", uuid: str = "", location: str = "") -> None:
        self.host = host
        self.port = port
        self.path = path
        self.name = name  # the mDNS instance name; blank for a configured printer
        self.make_and_model = make_and_model
        self.uuid = uuid  # from mDNS TXT
        self.location = location
        self.native: Optional[str] = None  # fixed at the first read, for the life of the worker
        self.attrs: Optional[Dict[str, List[Any]]] = None
        self.error: Optional[IppError] = None
        # What it last said about itself, kept while it cannot be read.
        self.reported_name = ""
        self.reported_make_and_model = ""
        self.mac: Optional[str] = None  # from this computer's neighbor table

    @property
    def address(self) -> Tuple[str, int, str]:
        return (self.host, self.port, self.path)

    def take(self, other: "Printer") -> None:
        """Takes what a newer answer says about the same printer (it may
        have a new address)."""
        self.host, self.port, self.path = other.host, other.port, other.path
        self.name = other.name or self.name
        self.make_and_model = other.make_and_model or self.make_and_model
        self.uuid = other.uuid or self.uuid
        self.location = other.location or self.location

    def first(self, key: str) -> Any:
        values = (self.attrs or {}).get(key) or []
        return values[0] if values else None


def route_safe(uuid: str) -> str:
    """A UUID as a native ID: without ``urn:uuid:``, lower case, with no
    ``/``, ``:``, white space or control characters, at most 128 characters."""
    text = uuid.strip().lower()
    if text.startswith("urn:uuid:"):
        text = text[len("urn:uuid:") :]
    return CONTROL.sub("-", text).strip("-")[:128].strip("-")


def native_id(printer: Printer) -> str:
    """The printer-uuid, else the UUID mDNS gave, else host and port."""
    for candidate in (printer.first("printer-uuid"), printer.uuid):
        if isinstance(candidate, str) and route_safe(candidate):
            return route_safe(candidate)
    return route_safe(f"host-{printer.host}-{printer.port}")


def split_make_and_model(text: str) -> Tuple[Optional[str], Optional[str]]:
    """("Acme", "LaserWriter 9000 series") from "Acme LaserWriter 9000 series".
    A single word is a model with no manufacturer."""
    words = text.split(None, 1)
    if len(words) == 2:
        return words[0], words[1].strip()
    return None, (words[0] if words else None)


def display_name(printer: Printer) -> str:
    """Its mDNS instance name (what the computer's printer list shows), else
    its printer-name (on some printers a serial-like host name), else its
    address."""
    return printer.name or printer.reported_name or printer.host


def make_and_model(printer: Printer) -> str:
    return printer.reported_make_and_model or printer.make_and_model


def level(value: Any) -> Optional[int]:
    """A marker level in percent; None when the printer does not know it."""
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        return None
    return min(value, 100)


def supplies(attrs: Dict[str, List[Any]]) -> List[Dict[str, Any]]:
    """One entry per marker: its name, color, type, level and whether it
    is at or below the printer's own low mark."""
    names = attrs.get("marker-names") or []
    levels, lows = attrs.get("marker-levels") or [], attrs.get("marker-low-levels") or []
    colors, types = attrs.get("marker-colors") or [], attrs.get("marker-types") or []

    def at(values: List[Any], i: int) -> Any:
        return values[i] if i < len(values) else None

    result = []
    for i, name in enumerate(names):
        percent, low_mark = level(at(levels, i)), level(at(lows, i))
        color, kind = at(colors, i), at(types, i)
        result.append(
            {
                "name": str(name),
                "color": color if isinstance(color, str) and color and color != "none" else None,
                "type": kind if isinstance(kind, str) and kind else None,
                "levelPercent": percent,
                "low": percent is not None and low_mark is not None and percent <= low_mark,
            }
        )
    return result


def text(values: Optional[List[Any]]) -> str:
    value = (values or [None])[0]
    return value.strip() if isinstance(value, str) else ""


def attributes(printer: Printer) -> Dict[str, Any]:
    """``connectivity``'s ``reachability``, and the plugin's own attributes
    (not in the Port OS catalog, so they stay on this computer)."""
    unreachable = printer.attrs is None and (printer.error is None or printer.error.unreachable)
    result: Dict[str, Any] = {"reachability": {"value": "UNREACHABLE" if unreachable else "OK"}}
    attrs = printer.attrs
    if attrs is None:
        return result
    state = STATES.get(printer.first("printer-state"))  # type: ignore[arg-type]
    if state is not None:
        result["printer-state"] = {"value": state}
    reasons = [str(r) for r in attrs.get("printer-state-reasons") or [] if isinstance(r, str) and r and r != "none"]
    result["state-reasons"] = {"value": reasons}
    result["state-message"] = {"value": text(attrs.get("printer-state-message"))}
    accepting = printer.first("printer-is-accepting-jobs")
    if isinstance(accepting, bool):
        result["accepting-jobs"] = {"value": accepting}
    result["location"] = {"value": text(attrs.get("printer-location")) or printer.location}
    result["supplies"] = {"value": supplies(attrs)}
    return result


def printer_route(printer: Printer) -> Dict[str, Any]:
    manufacturer, model = split_make_and_model(make_and_model(printer))
    return route(
        printer.native or native_id(printer),
        display_name(printer),
        {"connectivity": "1.0"},
        attributes=attributes(printer),
        availability="ready" if printer.attrs is not None else "unavailable",
        ontological_types=["PRINTER"],
        manufacturer=manufacturer,
        model=model,
        mac_addresses=[printer.mac],
    )


def read_error(printer: Printer, e: IppError) -> RpcError:
    who = display_name(printer)
    if e.status is not None:
        return RpcError(UNAVAILABLE, f"{who}: {e.message}", reason=f"IPP_STATUS_{e.status:04X}")
    if e.http_status is not None:
        return RpcError(UNAVAILABLE, f"{who}: {e.message}", reason=f"HTTP_STATUS_{e.http_status}")
    if e.unreachable:
        return RpcError(UNAVAILABLE, f"{who}: {e.message}", reason="DEVICE_UNREACHABLE")
    return RpcError(UNAVAILABLE, f"{who}: {e.message}")


class Printers(Instance):
    def __init__(self) -> None:
        self.ctx: Any = None
        self.printers: Dict[str, Printer] = {}
        self.hosts: Optional[List[Tuple[str, int, str]]] = None  # configured; None means discover
        self.mdns_address = ipp_discovery.MDNS_ADDRESS
        self.discovery_timeout = 3.0
        self.timeout = 5.0
        self.revision = 1
        self.poller: Optional["asyncio.Task[None]"] = None
        self.lock: Optional[asyncio.Lock] = None  # made in start, on the running loop
        self.problem: Optional[str] = None  # why the last look for printers failed

    async def validate_config(self, config):
        hosts = config.get("hosts")
        if hosts is None:
            return
        if not isinstance(hosts, list) or not all(isinstance(h, str) and h.strip() for h in hosts):
            raise RpcError(INVALID_CONFIG, 'hosts must be a list of printer addresses, such as ["ipp://192.168.1.40:631/ipp/print"]')
        for host in hosts:
            try:
                ipp.split_uri(host)
            except ValueError as e:
                raise RpcError(INVALID_CONFIG, f"hosts: {e}") from None

    async def start(self, ctx, config):
        self.ctx = ctx
        self.lock = asyncio.Lock()
        await self.validate_config(config)
        if config.get("hosts") is not None:
            self.hosts = [ipp.split_uri(h) for h in config["hosts"]]
        self.discovery_timeout = config.get("discovery_timeout_ms", 3000) / 1000
        self.timeout = config.get("request_timeout_ms", 5000) / 1000
        await self.refresh()
        interval = config.get("poll_interval_ms", 60000) / 1000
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

    async def candidates(self) -> List[Printer]:
        if self.hosts is not None:
            return [Printer(host, port, path) for host, port, path in self.hosts]
        answers = await self.call(ipp_discovery.discover, self.discovery_timeout, self.mdns_address)
        return [
            Printer(str(a["address"]), int(a["port"]), str(a["path"]), str(a["name"]), str(a["make_and_model"]), str(a["uuid"]), str(a["location"]))  # type: ignore[arg-type]
            for a in answers
        ]

    def known(self, candidate: Printer) -> Optional[Printer]:
        """The printer already known as this candidate: the same mDNS UUID,
        or else the same address."""
        for printer in self.printers.values():
            if candidate.uuid and printer.uuid and route_safe(candidate.uuid) == route_safe(printer.uuid):
                return printer
        for printer in self.printers.values():
            if printer.address == candidate.address:
                return printer
        return None

    async def refresh(self) -> None:
        """Looks for printers, then reads each one."""
        if self.lock is None:
            self.lock = asyncio.Lock()
        async with self.lock:
            found: List[Printer] = []
            for candidate in await self.candidates():
                printer = self.known(candidate)
                if printer is None:
                    printer = candidate
                else:
                    printer.take(candidate)
                if all(printer is not p for p in found):
                    found.append(printer)
            if self.hosts is None:
                # mDNS answers can be lost, so a printer that did not answer
                # this time is kept; reading it shows whether it is still there.
                found += [p for p in self.printers.values() if all(p is not f for f in found)]
            await asyncio.gather(*(self.read(p, quiet=True) for p in found))
            printers: Dict[str, Printer] = {}
            for printer in found:
                if printer.native is None:
                    printer.native = native_id(printer)
                printers.setdefault(printer.native, printer)
            self.printers = printers
            if not printers:
                self.problem = "no IPP printer answered on the local network"
            elif all(p.attrs is None for p in printers.values()):
                self.problem = "no printer could be read"
            else:
                self.problem = None

    async def read(self, printer: Printer, quiet: bool = False) -> Printer:
        """Reads the printer's attributes; while it cannot be read they are
        None (and, with ``quiet``, the error is not raised)."""
        try:
            printer.attrs = await self.call(ipp.get_printer_attributes, printer.host, printer.port, printer.path, self.timeout)
            printer.error = None
            for field, key in (("reported_name", "printer-name"), ("reported_make_and_model", "printer-make-and-model")):
                value = printer.first(key)
                if isinstance(value, str) and value.strip():
                    setattr(printer, field, value.strip())
            # The printer just answered, so the neighbor table has its address.
            printer.mac = await self.call(neighbor_mac, printer.host) or printer.mac
        except IppError as e:
            printer.attrs, printer.error = None, e
            if not quiet:
                raise read_error(printer, e) from None
        return printer

    def snapshot(self) -> Dict[str, Tuple[Dict[str, Any], Dict[str, Any]]]:
        """Each printer's route without its attributes, and its attributes."""
        result = {}
        for native, printer in self.printers.items():
            r = printer_route(printer)
            result[native] = ({k: v for k, v in r.items() if k != "attributes"}, attributes(printer))
        return result

    async def poll(self, interval: float) -> None:
        """Picks up printers coming and going, and changes in their state
        and supplies."""
        while True:
            await asyncio.sleep(interval)
            before = self.snapshot()
            try:
                await self.refresh()
            except Exception as e:  # noqa: BLE001 - keep polling whatever one round hit
                print(f"ipp-printer: poll failed: {e}", file=sys.stderr)
                continue
            await self.publish_changes(before)

    async def publish_changes(self, before: Dict[str, Tuple[Dict[str, Any], Dict[str, Any]]]) -> None:
        now = self.snapshot()
        if list(now) != list(before) or any(before[n][0] != now[n][0] for n in now):
            self.routes_revision += 1
            await self.ctx.routes_changed(self.routes_revision)
        for native, (_, attrs) in now.items():
            if native in before and before[native][1] != attrs:
                self.revision += 1
                await self.ctx.publish_attributes(native, self.revision, attrs)

    async def enumerate_routes(self):
        return [printer_route(p) for p in self.printers.values()]

    async def find(self, native: str) -> Printer:
        if native not in self.printers:
            await self.refresh()
        if native not in self.printers:
            raise RpcError(NOT_FOUND, f"no IPP printer {native!r} on the local network")
        return self.printers[native]

    async def query_attributes(self, native_id, names):
        printer = await self.find(native_id)
        before = self.snapshot()
        try:
            await self.read(printer)
        finally:
            await self.publish_changes(before)
        return attributes(printer)


if __name__ == "__main__":
    run(Printers(), VERSION)
