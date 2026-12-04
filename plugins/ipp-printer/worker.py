"""IPP printers: each network printer that speaks IPP (driverless printers
advertise ``_ipp._tcp``) becomes a Port OS device that reports its state
and its supply (toner or ink) levels, and, only where the instance allows
it, prints images.

Read only by default: the only IPP operation sent is Get-Printer-Attributes.
With ``allow_print`` the routes gain the ``printer`` interface, whose
``print-document`` checks the job with Validate-Job and then sends it with
Print-Job; ``get-job`` and ``cancel-job`` act only on jobs this worker sent.
Local only: printers are found with mDNS and used over IPP on the LAN.
Config: ``hosts`` (optional printer URIs or addresses; when absent,
printers are discovered), ``discovery_timeout_ms``, ``request_timeout_ms``,
``poll_interval_ms`` (0 turns polling off), ``allow_print``.

A printer's native ID is its UUID, so it survives the printer changing its
IP address or name.
"""

import asyncio
import base64
import binascii
import collections
import re
import sys
from typing import Any, Dict, List, Optional, Tuple

import ipp
import ipp_discovery
import raster
from ipp import IppError
from portos_sdk import (
    CAPABILITY_PREFIX,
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

VERSION = "0.1.0"
# printer-state (RFC 8011 section 5.4.11).
STATES = {3: "IDLE", 4: "PROCESSING", 5: "STOPPED"}
# printer-state-reasons keywords (without -report, -warning or -error) as
# the printer interface's reasons; any other is OTHER.
REASONS = {
    "media-empty": "MEDIA_EMPTY",
    "media-needed": "MEDIA_EMPTY",
    "media-low": "MEDIA_LOW",
    "media-jam": "MEDIA_JAM",
    "marker-supply-empty": "MARKER_SUPPLY_EMPTY",
    "toner-empty": "MARKER_SUPPLY_EMPTY",
    "marker-supply-low": "MARKER_SUPPLY_LOW",
    "toner-low": "MARKER_SUPPLY_LOW",
    "marker-waste-full": "MARKER_WASTE_FULL",
    "cover-open": "COVER_OPEN",
    "door-open": "COVER_OPEN",
    "interlock-open": "COVER_OPEN",
    "output-area-full": "OUTPUT_AREA_FULL",
    "offline": "OFFLINE",
    "shutdown": "OFFLINE",
    "paused": "PAUSED",
    "moving-to-paused": "PAUSED",
}
# The printer interface's document types, sides and color modes, from IPP.
DOCUMENT_TYPES = ("image/jpeg", "image/png", "application/pdf")
SIDES_NAMES = {"one-sided": "ONE_SIDED", "two-sided-long-edge": "TWO_SIDED_LONG_EDGE", "two-sided-short-edge": "TWO_SIDED_SHORT_EDGE"}
COLOR_NAMES = {"color": "COLOR", "monochrome": "MONOCHROME"}
PWG_MEDIA = re.compile(r"^[a-z0-9]+_[a-z0-9.-]+_[0-9.]+x[0-9.]+(mm|in)$")
MAX_MEDIA = 64
# marker-levels below 0: -1 not available, -2 unknown, -3 some remaining.
CONTROL = re.compile(r"[\x00-\x20\x7f/:]+")

# A document arrives inline in one plugin-protocol line (at most 1 MiB), so
# its base64 must leave room for the rest of the message.
MAX_DOCUMENT_BYTES = 512 * 1024
# A job's document can take the printer a while to take in.
MIN_PRINT_TIMEOUT = 60.0
# While jobs this worker sent are not done, their printer is read this
# often, so printer-state shows them printing; for at most WATCH_LIMIT.
WATCH_INTERVAL = 2.0
WATCH_LIMIT = 15 * 60.0
DONE_JOB_STATES = (7, 8, 9)  # canceled, aborted, completed
MAX_COPIES = 99
# The most PWG raster drawn for one job, all copies together.
MAX_RASTER_BYTES = 64 * 1024 * 1024
MAX_JOBS = 256
DEFAULT_MEDIA = "na_letter_8.5x11in"
# job-state (RFC 8011 section 5.3.7).
JOB_STATES = {3: "PENDING", 4: "HELD", 5: "PROCESSING", 6: "STOPPED", 7: "CANCELED", 8: "ABORTED", 9: "COMPLETED"}
SIDES = ("one-sided", "two-sided-long-edge", "two-sided-short-edge")
COLOR_MODES = ("auto", "color", "monochrome")
MEDIA_NAME = re.compile(r"^[a-z0-9][a-z0-9_.-]{0,63}$")
# The first bytes of each format the plugin knows, to refuse a mislabeled document.
SIGNATURES = {
    "image/jpeg": b"\xff\xd8\xff",
    "image/png": raster.PNG_SIGNATURE,
    "image/pwg-raster": b"RaS2",
    "image/urf": b"UNIRAST",
    "application/pdf": b"%PDF-",
}
# IPP statuses that mean the request itself was wrong, not the printer.
BAD_REQUEST_STATUSES = {0x0001, 0x0400, 0x0408, 0x040A, 0x040B}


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


def supply_type(kind: Any) -> str:
    """The printer interface's supply type for an IPP marker-types value."""
    kind = kind.lower() if isinstance(kind, str) else ""
    if "waste" in kind:
        return "WASTE"
    if "ribbon" in kind:
        return "RIBBON"
    if "toner" in kind:
        return "TONER"
    if "ink" in kind:
        return "INK"
    if kind in ("opc", "drum") or "drum" in kind:
        return "DRUM"
    return "OTHER"


def supplies(attrs: Dict[str, List[Any]]) -> List[Dict[str, Any]]:
    """The printer interface's supplies: one per marker, with its name,
    type, color (one #RRGGBB, else none) and level when known."""
    names = attrs.get("marker-names") or []
    levels = attrs.get("marker-levels") or []
    colors, types = attrs.get("marker-colors") or [], attrs.get("marker-types") or []

    def at(values: List[Any], i: int) -> Any:
        return values[i] if i < len(values) else None

    result = []
    for i, name in enumerate(names[:32]):
        name = str(name).strip()[:128] or f"Supply {i + 1}"
        item: Dict[str, Any] = {"name": name, "type": supply_type(at(types, i))}
        color = at(colors, i)
        if isinstance(color, str) and re.fullmatch(r"#[0-9A-Fa-f]{6}", color):
            item["color"] = color.upper()
        percent = level(at(levels, i))
        if percent is not None:
            item["levelPercent"] = percent
        result.append(item)
    return result


def reasons(keywords: List[str]) -> List[str]:
    """The printer interface's reasons for IPP printer-state-reasons.
    Reports (-report) are only informational and left out."""
    result: List[str] = []
    for keyword in keywords:
        if keyword.endswith("-report"):
            continue
        base = re.sub(r"-(warning|error)$", "", keyword)
        reason = REASONS.get(base, "OTHER")
        if reason not in result:
            result.append(reason)
    return result


def configuration(attrs: Dict[str, List[Any]]) -> Dict[str, Any]:
    """The printer interface's configuration: what the printer takes, from
    its own answers. A list it gives nothing for is left out."""
    config: Dict[str, Any] = {}
    printable = printable_formats(attrs)
    types = [t for t in DOCUMENT_TYPES if t in printable]
    sides = [SIDES_NAMES[s] for s in SIDES_NAMES if s in (attrs.get("sides-supported") or [])]
    colors = [COLOR_NAMES[c] for c in COLOR_NAMES if c in (attrs.get("print-color-mode-supported") or [])]
    media: List[str] = []
    for m in attrs.get("media-supported") or []:
        if isinstance(m, str) and not m.startswith("custom_") and PWG_MEDIA.match(m) and len(m) <= 64 and m not in media:
            media.append(m)
    for key, values in (("supportedDocumentTypes", types), ("supportedSides", sides), ("supportedColorModes", colors), ("supportedMedia", media[:MAX_MEDIA])):
        if values:
            config[key] = values
    return config


def text(values: Optional[List[Any]]) -> str:
    value = (values or [None])[0]
    return value.strip() if isinstance(value, str) else ""


def attributes(printer: Printer) -> Dict[str, Any]:
    """``connectivity``'s ``reachability``, the printer interface's
    ``printer-state`` and ``supplies``, and the plugin's own attributes
    (not in the Port OS catalog, so they stay on this computer)."""
    unreachable = printer.attrs is None and (printer.error is None or printer.error.unreachable)
    result: Dict[str, Any] = {"reachability": {"value": "UNREACHABLE" if unreachable else "OK"}}
    attrs = printer.attrs
    if attrs is None:
        return result
    keywords = [str(r) for r in attrs.get("printer-state-reasons") or [] if isinstance(r, str) and r and r != "none"]
    state = STATES.get(printer.first("printer-state"))  # type: ignore[arg-type]
    accepting = printer.first("printer-is-accepting-jobs")
    if state is not None:
        result["printer-state"] = {"value": state, "acceptingJobs": accepting is not False, "reasons": reasons(keywords)}
    result["state-reasons"] = {"value": keywords}
    result["state-message"] = {"value": text(attrs.get("printer-state-message"))}
    result["location"] = {"value": text(attrs.get("printer-location")) or printer.location}
    result["supplies"] = {"items": supplies(attrs)}
    return result


def printer_route(printer: Printer, allow_print: bool = False) -> Dict[str, Any]:
    manufacturer, model = split_make_and_model(make_and_model(printer))
    # The printer interface carries its state and supplies, so it is there
    # even when the instance may not print; it then has no print-document.
    config = configuration(printer.attrs) if printer.attrs is not None else {}
    can_print = allow_print and "supportedDocumentTypes" in config
    printer_interface: Dict[str, Any] = {"version": "1.0"}
    if not can_print:
        printer_interface["messages"] = ["get-job", "cancel-job"]
    if config:
        printer_interface["configuration"] = config
    interfaces: Dict[str, Any] = {"connectivity": "1.0", "printer": printer_interface}
    return route(
        printer.native or native_id(printer),
        display_name(printer),
        interfaces,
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


class PrintRequest:
    """A checked print-document body."""

    def __init__(self, data: bytes, mime_type: str, title: str, copies: Optional[int], sides: Optional[str], color_mode: Optional[str], media: Optional[str]) -> None:
        self.data = data
        self.mime_type = mime_type
        self.title = title
        self.copies = copies
        self.sides = sides
        self.color_mode = color_mode
        self.media = media


def body_of(msg: Dict[str, Any]) -> Dict[str, Any]:
    body = msg.get("body")
    return body if isinstance(body, dict) else {}


def keyword(body: Dict[str, Any], field: str, allowed: Tuple[str, ...]) -> Optional[str]:
    """An optional choice, given as an IPP keyword (two-sided-long-edge) or
    in Port OS style (TWO_SIDED_LONG_EDGE)."""
    value = body.get(field)
    if value is None:
        return None
    text = value.strip().lower().replace("_", "-") if isinstance(value, str) else None
    if text not in allowed:
        raise RpcError(INVALID_PARAMS, f"{field} must be one of {', '.join(a.upper().replace('-', '_') for a in allowed)}")
    return text


def print_request(body: Dict[str, Any]) -> PrintRequest:
    """Checks a print-document body. Raises INVALID_PARAMS or UNSUPPORTED."""
    document = body.get("document")
    if not isinstance(document, dict):
        raise RpcError(INVALID_PARAMS, "document is required: {data (base64), mimeType}")
    if document.get("url") is not None:
        raise RpcError(UNSUPPORTED, "document url is not supported yet; send the document inline as data", reason="DOCUMENT_URL_UNSUPPORTED")
    data, mime_type = document.get("data"), document.get("mimeType")
    if not isinstance(data, str) or not data:
        raise RpcError(INVALID_PARAMS, "document.data must be the document in base64")
    if not isinstance(mime_type, str) or not mime_type.strip():
        raise RpcError(INVALID_PARAMS, "document.mimeType is required, such as image/jpeg")
    if len(data) > (MAX_DOCUMENT_BYTES + 2) // 3 * 4 + 4:
        raise RpcError(INVALID_PARAMS, f"the document is larger than {MAX_DOCUMENT_BYTES // 1024} KiB", reason="DOCUMENT_TOO_LARGE")
    try:
        raw = base64.b64decode(data, validate=True)
    except (binascii.Error, ValueError):
        raise RpcError(INVALID_PARAMS, "document.data is not valid base64") from None
    if len(raw) > MAX_DOCUMENT_BYTES:
        raise RpcError(INVALID_PARAMS, f"the document is larger than {MAX_DOCUMENT_BYTES // 1024} KiB", reason="DOCUMENT_TOO_LARGE")
    mime = mime_type.split(";")[0].strip().lower()
    signature = SIGNATURES.get(mime)
    if signature is not None and not raw.startswith(signature):
        raise RpcError(INVALID_PARAMS, f"the document is not {mime}", reason="INVALID_DOCUMENT")
    title = body.get("title", "Port OS")
    if not isinstance(title, str):
        raise RpcError(INVALID_PARAMS, "title must be a string")
    title = re.sub(r"[\x00-\x1f\x7f]+", " ", title).strip()[:255] or "Port OS"
    copies = body.get("copies")
    if copies is not None and (isinstance(copies, bool) or not isinstance(copies, int) or not 1 <= copies <= MAX_COPIES):
        raise RpcError(INVALID_PARAMS, f"copies must be a whole number from 1 to {MAX_COPIES}")
    media = body.get("media")
    if media is not None and (not isinstance(media, str) or not MEDIA_NAME.match(media)):
        raise RpcError(INVALID_PARAMS, "media must be a PWG media name, such as na_letter_8.5x11in or iso_a4_210x297mm")
    return PrintRequest(raw, mime, title, copies, keyword(body, "sides", SIDES), keyword(body, "colorMode", COLOR_MODES), media)


def resolution(caps: Dict[str, List[Any]]) -> Optional[int]:
    """The PWG raster resolution to draw at, in dots per inch: the lowest
    the printer takes from 300 up, else its highest."""
    dpis = []
    for value in caps.get("pwg-raster-document-resolution-supported") or []:
        if isinstance(value, tuple) and len(value) == 3 and value[0] == value[1] and value[0] > 0:
            dpis.append(value[0] if value[2] == 3 else round(value[0] * 2.54))  # 3: dpi, 4: dots per cm
    if not dpis:
        return None
    return min((d for d in dpis if d >= 300), default=max(dpis))


def printable_formats(caps: Dict[str, List[Any]]) -> List[str]:
    """What print-document takes for this printer: what it takes itself,
    and PNG when it takes PWG raster."""
    native = [f for f in caps.get("document-format-supported") or [] if isinstance(f, str) and f != "application/octet-stream"]
    if "image/pwg-raster" in native and "image/png" not in native:
        native.append("image/png")
    return native


def prepare(request: PrintRequest, caps: Dict[str, List[Any]]) -> Tuple[str, bytes, Optional[str]]:
    """(document-format, document, media to ask for) for a request: the
    document as it is when the printer takes its format, else a PNG drawn
    as PWG raster, one page per copy. Raises RpcError."""
    native = [f for f in caps.get("document-format-supported") or [] if isinstance(f, str)]
    if request.mime_type in native and request.mime_type != "application/octet-stream":
        return request.mime_type, request.data, request.media
    dpi = resolution(caps)
    if request.mime_type != "image/png" or "image/pwg-raster" not in native or dpi is None:
        formats = ", ".join(printable_formats(caps)) or "nothing Port OS can send"
        raise RpcError(INVALID_PARAMS, f"this printer cannot print {request.mime_type}; it takes {formats}", reason="UNSUPPORTED_DOCUMENT_FORMAT")
    types = [t for t in caps.get("pwg-raster-document-type-supported") or [] if isinstance(t, str)]
    media = request.media or next((m for m in caps.get("media-default") or [] if isinstance(m, str)), DEFAULT_MEDIA)
    try:
        image = raster.decode_png(request.data)
        gray = request.color_mode == "monochrome" or image.channels == 1
        if gray and "sgray_8" in types:
            image = raster.to_gray(image)
        elif "srgb_8" in types:
            image = raster.to_rgb(image)
        elif "sgray_8" in types:
            image = raster.to_gray(image)
        else:
            raise RpcError(INVALID_PARAMS, "this printer takes no 8-bit gray or RGB raster", reason="UNSUPPORTED_DOCUMENT_FORMAT")
        return "image/pwg-raster", raster.pwg_raster(image, media, dpi, request.copies or 1, MAX_RASTER_BYTES), media
    except raster.RasterTooLarge as e:
        raise RpcError(INVALID_PARAMS, f"{e}; print fewer copies or a smaller image", reason="DOCUMENT_TOO_LARGE") from None
    except raster.ImageError as e:
        raise RpcError(INVALID_PARAMS, str(e), reason="INVALID_DOCUMENT") from None


def job_attributes(request: PrintRequest, document_format: str, media: Optional[str]) -> List[Tuple[int, str, List[Any]]]:
    """The job's attributes. A PNG's copies are already pages of its raster
    (``prepare``), so they are not asked for again, and the job is
    one-sided so that each copy gets its own sheet."""
    job: List[Tuple[int, str, List[Any]]] = []
    drawn = document_format == "image/pwg-raster" and request.mime_type == "image/png"
    if request.copies is not None and not drawn:
        job.append((ipp.INTEGER, "copies", [request.copies]))
    if drawn and (request.copies or 1) > 1:
        job.append((ipp.KEYWORD, "sides", ["one-sided"]))
    elif request.sides is not None:
        job.append((ipp.KEYWORD, "sides", [request.sides]))
    if request.color_mode is not None:
        job.append((ipp.KEYWORD, "print-color-mode", [request.color_mode]))
    if media is not None:
        job.append((ipp.KEYWORD, "media", [media]))
    return job


def job_of(job_id: int, values: Dict[str, List[Any]], default_state: str = "PENDING") -> Dict[str, Any]:
    """The printer interface's job from the job attributes the printer gave.
    ``default_state`` stands in when the printer gave no state."""
    state = (values.get("job-state") or [None])[0]
    job: Dict[str, Any] = {"jobId": str(job_id), "state": JOB_STATES.get(state, default_state) if isinstance(state, int) else default_state}
    pages = (values.get("job-impressions-completed") or [None])[0]
    if isinstance(pages, int) and not isinstance(pages, bool) and pages >= 0:
        job["pagesCompleted"] = pages
    return job


def job_response(name: str, job: Dict[str, Any]) -> Dict[str, Any]:
    """A ``<message>-response`` of the printer interface carrying ``job``."""
    return {"header": {"namespace": CAPABILITY_PREFIX + "printer", "name": f"{name}-response", "version": "1.0"}, "body": {"job": job}}


def job_error(printer: Printer, e: IppError, operation: str, effect: bool) -> RpcError:
    """A failed job request. ``effect``: the request changes something
    (Print-Job, Cancel-Job), so one that may have reached the printer
    without an answer saying what it did has an unknown outcome."""
    who = display_name(printer)
    if effect and (e.sent or (e.http_status is not None and e.http_status >= 500)):
        return RpcError(OUTCOME_UNKNOWN, f"{who}: {e.message}; the printer may have {operation}")
    if e.status is not None:
        code = INVALID_PARAMS if e.status in BAD_REQUEST_STATUSES else CONFLICT if e.status == 0x0404 else UNAVAILABLE
        return RpcError(code, f"{who}: {e.message}", reason=f"IPP_STATUS_{e.status:04X}")
    return read_error(printer, e)


def job_id_of(body: Dict[str, Any]) -> int:
    job_id = body.get("jobId")
    if isinstance(job_id, str) and job_id.isdigit():
        job_id = int(job_id)
    if isinstance(job_id, bool) or not isinstance(job_id, int) or not 0 < job_id <= 0x7FFFFFFF:
        raise RpcError(INVALID_PARAMS, "jobId must be the job ID print-document returned")
    return job_id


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
        self.allow_print = False
        # The jobs this worker sent, by (printer native ID, job-id), oldest first.
        self.jobs: "collections.OrderedDict[Tuple[str, int], str]" = collections.OrderedDict()
        # Per printer, the jobs being watched and the task watching them.
        self.watched: Dict[str, set] = {}
        self.watchers: Dict[str, "asyncio.Task[None]"] = {}

    async def validate_config(self, config):
        if not isinstance(config.get("allow_print", False), bool):
            raise RpcError(INVALID_CONFIG, "allow_print must be true or false")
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
        self.allow_print = config.get("allow_print", False)
        await self.refresh()
        interval = config.get("poll_interval_ms", 60000) / 1000
        if interval > 0:
            self.poller = asyncio.ensure_future(self.poll(interval))

    async def stop(self):
        if self.poller is not None:
            self.poller.cancel()
            self.poller = None
        for task in self.watchers.values():
            task.cancel()
        self.watchers.clear()

    def watch(self, native: str, job_id: int) -> None:
        """Reads the printer every WATCH_INTERVAL until its watched jobs are
        done, publishing what changes, such as PROCESSING while it prints."""
        self.watched.setdefault(native, set()).add(job_id)
        if native not in self.watchers or self.watchers[native].done():
            self.watchers[native] = asyncio.ensure_future(self.watching(native))

    async def watching(self, native: str) -> None:
        deadline = asyncio.get_running_loop().time() + WATCH_LIMIT
        try:
            while self.watched.get(native) and asyncio.get_running_loop().time() < deadline:
                await asyncio.sleep(WATCH_INTERVAL)
                printer = self.printers.get(native)
                if printer is None:
                    break
                before = self.snapshot()
                await self.read(printer, quiet=True)
                for job_id in list(self.watched[native]):
                    try:
                        values = await self.call(ipp.get_job_attributes, printer.host, printer.port, printer.path, self.timeout, job_id)
                    except IppError as e:
                        if e.status is not None:  # the printer no longer knows it
                            self.watched[native].discard(job_id)
                        continue
                    state = (values.get("job-state") or [None])[0]
                    if state in DONE_JOB_STATES:
                        self.watched[native].discard(job_id)
                await self.publish_changes(before)
        except asyncio.CancelledError:
            raise
        except Exception as e:  # noqa: BLE001 - a failed watch only loses updates
            print(f"ipp-printer: watching {native} failed: {e}", file=sys.stderr)
        finally:
            self.watched.pop(native, None)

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
            r = printer_route(printer, self.allow_print)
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
        return [printer_route(p, self.allow_print) for p in self.printers.values()]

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

    # --- Printing (only with allow_print) ----------------------------------

    def check_print_allowed(self) -> None:
        if not self.allow_print:
            raise RpcError(DENIED, "printing is off for this instance; set allow_print = true in its [config] to turn it on", reason="PRINTING_DISABLED")

    def remember(self, native: str, job_id: int, title: str) -> None:
        self.jobs[(native, job_id)] = title
        self.jobs.move_to_end((native, job_id))
        while len(self.jobs) > MAX_JOBS:
            self.jobs.popitem(last=False)

    def own_job(self, native: str, body: Dict[str, Any]) -> int:
        job_id = job_id_of(body)
        if (native, job_id) not in self.jobs:
            raise RpcError(NOT_FOUND, f"no job {job_id} sent by this instance to this printer", reason="UNKNOWN_JOB")
        return job_id

    @message("printer/print-document")
    async def print_document(self, native, msg):
        self.check_print_allowed()
        request = print_request(body_of(msg))
        printer = await self.find(native)
        try:
            caps = await self.call(ipp.get_printer_attributes, printer.host, printer.port, printer.path, self.timeout, ipp.PRINT_CAPABILITIES)
        except IppError as e:
            raise read_error(printer, e) from None
        document_format, document, media = await self.call(prepare, request, caps)
        job = job_attributes(request, document_format, media)
        where = (printer.host, printer.port, printer.path)
        try:
            await self.call(ipp.validate_job, *where, self.timeout, document_format, request.title, job)
        except IppError as e:
            raise job_error(printer, e, "printed it", effect=False) from None
        try:
            values = await self.call(ipp.print_job, *where, max(self.timeout, MIN_PRINT_TIMEOUT), document_format, request.title, job, document)
        except IppError as e:
            raise job_error(printer, e, "printed it", effect=True) from None
        job_id = values["job-id"][0]
        self.remember(native, job_id, request.title)
        self.watch(native, job_id)
        return job_response("print-document", job_of(job_id, values))

    @message("printer/get-job")
    async def get_job(self, native, msg):
        job_id = self.own_job(native, body_of(msg))
        printer = await self.find(native)
        try:
            values = await self.call(ipp.get_job_attributes, printer.host, printer.port, printer.path, self.timeout, job_id)
        except IppError as e:
            raise job_error(printer, e, "", effect=False) from None
        return job_response("get-job", job_of(job_id, values))

    @message("printer/cancel-job")
    async def cancel_job(self, native, msg):
        job_id = self.own_job(native, body_of(msg))
        printer = await self.find(native)
        try:
            await self.call(ipp.cancel_job, printer.host, printer.port, printer.path, self.timeout, job_id)
        except IppError as e:
            raise job_error(printer, e, "canceled it", effect=True) from None
        # The cancel is done; the job's state says whether it has stopped yet.
        try:
            values = await self.call(ipp.get_job_attributes, printer.host, printer.port, printer.path, self.timeout, job_id)
        except IppError:
            values = {}
        return job_response("cancel-job", job_of(job_id, values, default_state="CANCELED"))


if __name__ == "__main__":
    run(Printers(), VERSION)
