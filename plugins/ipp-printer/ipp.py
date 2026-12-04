"""A minimal IPP/1.1 encoder and decoder (RFC 8010) and the one request the
plugin sends: Get-Printer-Attributes (RFC 8011 section 4.2.5), over HTTP
POST with ``Content-Type: application/ipp``. Standard library only.

The plugin only reads. It never sends a job, a cancel or an
administrative operation.

Usage: ``python ipp.py ipp://host:631/ipp/print`` prints what the printer
reports about itself and its supplies.
"""

import http.client
import itertools
import struct
import sys
import time
import urllib.parse
from typing import Any, Dict, List, Optional, Sequence, Tuple

GET_PRINTER_ATTRIBUTES = 0x000B
DEFAULT_PORT = 631
MAX_RESPONSE_BYTES = 1024 * 1024

# Delimiter tags (RFC 8010 section 3.5.1).
OPERATION_ATTRIBUTES = 0x01
JOB_ATTRIBUTES = 0x02
END_OF_ATTRIBUTES = 0x03
PRINTER_ATTRIBUTES = 0x04
UNSUPPORTED_ATTRIBUTES = 0x05

# Value tags (RFC 8010 section 3.5.2).
UNSUPPORTED_VALUE = 0x10
UNKNOWN_VALUE = 0x12
NO_VALUE = 0x13
INTEGER = 0x21
BOOLEAN = 0x22
ENUM = 0x23
OCTET_STRING = 0x30
DATE_TIME = 0x31
RESOLUTION = 0x32
RANGE_OF_INTEGER = 0x33
BEGIN_COLLECTION = 0x34
TEXT_WITH_LANGUAGE = 0x35
NAME_WITH_LANGUAGE = 0x36
END_COLLECTION = 0x37
TEXT = 0x41
NAME = 0x42
KEYWORD = 0x44
URI = 0x45
URI_SCHEME = 0x46
CHARSET = 0x47
NATURAL_LANGUAGE = 0x48
MIME_MEDIA_TYPE = 0x49
MEMBER_ATTR_NAME = 0x4A
EXTENSION = 0x7F

STRING_TAGS = {TEXT, NAME, KEYWORD, URI, URI_SCHEME, CHARSET, NATURAL_LANGUAGE, MIME_MEDIA_TYPE, MEMBER_ATTR_NAME}
OUT_OF_BAND_TAGS = {UNSUPPORTED_VALUE, 0x11, UNKNOWN_VALUE, NO_VALUE, 0x15, 0x16, 0x17}

# The attributes the plugin asks for.
REQUESTED = [
    "printer-name",
    "printer-make-and-model",
    "printer-state",
    "printer-state-reasons",
    "printer-state-message",
    "printer-uuid",
    "printer-location",
    "printer-is-accepting-jobs",
    "marker-names",
    "marker-levels",
    "marker-colors",
    "marker-types",
    "marker-low-levels",
]

# Status codes worth a name in a message (RFC 8011 section B).
STATUS_NAMES = {
    0x0000: "successful-ok",
    0x0001: "successful-ok-ignored-or-substituted-attributes",
    0x0002: "successful-ok-conflicting-attributes",
    0x0400: "client-error-bad-request",
    0x0401: "client-error-forbidden",
    0x0402: "client-error-not-authenticated",
    0x0403: "client-error-not-authorized",
    0x0404: "client-error-not-possible",
    0x0405: "client-error-timeout",
    0x0406: "client-error-not-found",
    0x040B: "client-error-attributes-or-values-not-supported",
    0x0500: "server-error-internal-error",
    0x0501: "server-error-operation-not-supported",
    0x0502: "server-error-service-unavailable",
    0x0503: "server-error-version-not-supported",
    0x0505: "server-error-temporary-error",
    0x0507: "server-error-busy",
}

_request_ids = itertools.count(1)


class IppError(Exception):
    """A printer that could not be read.

    ``status`` is the IPP status code when the printer answered with one
    other than successful-ok; ``http_status`` the HTTP status when it did
    not answer with 200; ``unreachable`` is true when it could not be
    reached at all (no connection, a timeout, a dropped connection)."""

    def __init__(self, message: str, status: Optional[int] = None, http_status: Optional[int] = None, unreachable: bool = False) -> None:
        super().__init__(message)
        self.message = message
        self.status = status
        self.http_status = http_status
        self.unreachable = unreachable


class Attribute:
    """One attribute: its value tag (of the first value) and its values."""

    def __init__(self, name: str, tag: int, values: List[Any]) -> None:
        self.name = name
        self.tag = tag
        self.values = values

    def __repr__(self) -> str:
        return f"Attribute({self.name!r}, 0x{self.tag:02X}, {self.values!r})"


class Message:
    """A decoded IPP request or response. ``code`` is the operation ID of a
    request or the status code of a response. ``groups`` holds each
    attribute group in order, as (delimiter tag, {name: Attribute})."""

    def __init__(self, version: Tuple[int, int], code: int, request_id: int, groups: List[Tuple[int, Dict[str, Attribute]]]) -> None:
        self.version = version
        self.code = code
        self.request_id = request_id
        self.groups = groups

    def group(self, tag: int) -> Dict[str, Attribute]:
        """The attributes of every group with this tag, merged."""
        merged: Dict[str, Attribute] = {}
        for group_tag, attributes in self.groups:
            if group_tag == tag:
                merged.update(attributes)
        return merged

    def values(self, tag: int = PRINTER_ATTRIBUTES) -> Dict[str, List[Any]]:
        return {name: a.values for name, a in self.group(tag).items()}


# --- Encoding ---------------------------------------------------------------


def _encode_value(tag: int, value: Any) -> bytes:
    if tag in (INTEGER, ENUM):
        return struct.pack("!i", int(value))
    if tag == BOOLEAN:
        return b"\x01" if value else b"\x00"
    if tag in OUT_OF_BAND_TAGS or tag in (BEGIN_COLLECTION, END_COLLECTION):
        return b""
    if isinstance(value, bytes):
        return value
    return str(value).encode("utf-8")


def encode(code: int, request_id: int, groups: Sequence[Tuple[int, Sequence[Tuple[int, str, Sequence[Any]]]]], version: Tuple[int, int] = (1, 1)) -> bytes:
    """Encodes a message. ``groups`` is a list of (delimiter tag,
    [(value tag, name, [values])]); the values of a multi-valued attribute
    follow the first with an empty name."""
    out = bytearray(struct.pack("!BBHI", version[0], version[1], code, request_id))
    for group_tag, attributes in groups:
        out.append(group_tag)
        for tag, name, values in attributes:
            for i, value in enumerate(values):
                raw_name = name.encode() if i == 0 else b""
                raw = _encode_value(tag, value)
                if len(raw_name) > 0x7FFF or len(raw) > 0x7FFF:
                    raise ValueError(f"attribute {name!r} is too long")
                out += struct.pack("!BH", tag, len(raw_name)) + raw_name + struct.pack("!H", len(raw)) + raw
    out.append(END_OF_ATTRIBUTES)
    return bytes(out)


def get_printer_attributes_request(printer_uri: str, request_id: int, requested: Sequence[str] = REQUESTED) -> bytes:
    """A Get-Printer-Attributes request for ``printer_uri``."""
    operation = [
        (CHARSET, "attributes-charset", ["utf-8"]),
        (NATURAL_LANGUAGE, "attributes-natural-language", ["en"]),
        (URI, "printer-uri", [printer_uri]),
        (NAME, "requesting-user-name", ["portos"]),
        (KEYWORD, "requested-attributes", list(requested)),
    ]
    return encode(GET_PRINTER_ATTRIBUTES, request_id, [(OPERATION_ATTRIBUTES, operation)])


# --- Decoding ---------------------------------------------------------------


def _decode_value(tag: int, raw: bytes) -> Any:
    """A value by its tag. Tags this decoder does not know give their raw bytes."""
    if tag in (INTEGER, ENUM) and len(raw) == 4:
        return struct.unpack("!i", raw)[0]
    if tag == BOOLEAN and len(raw) == 1:
        return raw != b"\x00"
    if tag in STRING_TAGS:
        return raw.decode("utf-8", errors="replace")
    if tag in (TEXT_WITH_LANGUAGE, NAME_WITH_LANGUAGE) and len(raw) >= 4:
        (n,) = struct.unpack("!H", raw[:2])
        if 2 + n + 2 <= len(raw):
            (m,) = struct.unpack("!H", raw[2 + n : 4 + n])
            return raw[4 + n : 4 + n + m].decode("utf-8", errors="replace")
    if tag in OUT_OF_BAND_TAGS:
        return None
    if tag == RANGE_OF_INTEGER and len(raw) == 8:
        return struct.unpack("!ii", raw)
    if tag == RESOLUTION and len(raw) == 9:
        return struct.unpack("!iib", raw)
    return bytes(raw)


def decode(data: bytes) -> Message:
    """Decodes a request or response. Raises ValueError for one that is
    truncated or malformed. Collections are not taken apart: an attribute
    whose value is a collection gets ``{}`` for it, and its members are
    skipped."""
    if len(data) < 8:
        raise ValueError("shorter than an IPP header")
    major, minor, code, request_id = struct.unpack("!BBHI", data[:8])
    offset = 8
    groups: List[Tuple[int, Dict[str, Attribute]]] = []
    current: Optional[Dict[str, Attribute]] = None
    last: Optional[Attribute] = None
    depth = 0  # inside a collection
    while True:
        if offset >= len(data):
            raise ValueError("no end-of-attributes tag")
        tag = data[offset]
        offset += 1
        if tag == END_OF_ATTRIBUTES:
            if depth:
                raise ValueError("collection not closed")
            break
        if tag < 0x10:
            if depth:
                raise ValueError("group delimiter inside a collection")
            current = {}
            groups.append((tag, current))
            last = None
            continue
        if offset + 2 > len(data):
            raise ValueError("truncated attribute name length")
        (name_length,) = struct.unpack("!H", data[offset : offset + 2])
        offset += 2
        name = data[offset : offset + name_length].decode("utf-8", errors="replace")
        offset += name_length
        if offset + 2 > len(data):
            raise ValueError("truncated attribute value length")
        (value_length,) = struct.unpack("!H", data[offset : offset + 2])
        offset += 2
        raw = data[offset : offset + value_length]
        offset += value_length
        if offset > len(data):
            raise ValueError("truncated attribute value")
        if current is None:
            raise ValueError("attribute before any group")
        if depth:
            # A collection's members, and collections nested in it: skipped.
            if tag == BEGIN_COLLECTION:
                depth += 1
            elif tag == END_COLLECTION:
                depth -= 1
            continue
        if tag == EXTENSION:
            value: Any = bytes(raw)
        elif tag == BEGIN_COLLECTION:
            depth = 1
            value = {}
        elif tag == END_COLLECTION:
            raise ValueError("end of a collection that was not begun")
        else:
            value = _decode_value(tag, raw)
        if name_length == 0:
            if last is None:
                raise ValueError("additional value without an attribute")
            last.values.append(value)
        else:
            last = Attribute(name, tag, [value])
            current[name] = last
    return Message((major, minor), code, request_id, groups)


# --- Transport --------------------------------------------------------------


def split_uri(uri: str) -> Tuple[str, int, str]:
    """(host, port, path) of an ipp:// or http:// printer URI, or of a bare
    ``host`` or ``host:port`` (then the path is ``/ipp/print``)."""
    text = uri.strip()
    if "://" not in text:
        text = "ipp://" + text
    parts = urllib.parse.urlsplit(text)
    if parts.scheme not in ("ipp", "http") or not parts.hostname:
        raise ValueError(f"not an ipp:// printer address: {uri!r}")
    if parts.username or parts.password or parts.query or parts.fragment:
        raise ValueError(f"a printer address has no user, query or fragment: {uri!r}")
    try:
        port = parts.port or DEFAULT_PORT
    except ValueError:
        raise ValueError(f"invalid port in {uri!r}") from None
    return parts.hostname, port, parts.path if parts.path not in ("", "/") else "/ipp/print"


def printer_uri(host: str, port: int, path: str) -> str:
    shown = f"[{host}]" if ":" in host else host
    return f"ipp://{shown}:{port}/{path.lstrip('/')}"


def get_printer_attributes(host: str, port: int, path: str, timeout: float) -> Dict[str, List[Any]]:
    """Reads the printer's attributes. Returns {name: [values]} from the
    printer group; raises IppError."""
    request_id = next(_request_ids) & 0x7FFFFFFF or 1
    body = get_printer_attributes_request(printer_uri(host, port, path), request_id)
    deadline = time.monotonic() + timeout
    conn = http.client.HTTPConnection(host, port, timeout=timeout)
    try:
        try:
            conn.request("POST", "/" + path.lstrip("/"), body=body, headers={"Content-Type": "application/ipp", "Accept": "application/ipp"})
            response = conn.getresponse()
            if response.status != 200:
                raise IppError(f"the printer answered HTTP {response.status} {response.reason}", http_status=response.status)
            length = response.getheader("Content-Length")
            if length is not None and length.isdigit() and int(length) > MAX_RESPONSE_BYTES:
                raise IppError(f"the printer's answer is larger than {MAX_RESPONSE_BYTES} bytes")
            data = b""
            while True:
                if time.monotonic() > deadline:
                    raise IppError("the printer did not finish answering in time", unreachable=True)
                chunk = response.read(65536)
                if not chunk:
                    break
                data += chunk
                if len(data) > MAX_RESPONSE_BYTES:
                    raise IppError(f"the printer's answer is larger than {MAX_RESPONSE_BYTES} bytes")
        except (OSError, http.client.HTTPException) as e:
            raise IppError(f"cannot reach the printer at {host}:{port}: {e or type(e).__name__}", unreachable=True) from None
    finally:
        conn.close()
    try:
        message = decode(data)
    except ValueError as e:
        raise IppError(f"the printer's answer is not valid IPP: {e}") from None
    if message.request_id != request_id:
        raise IppError("the printer answered another request")
    if message.code > 0x00FF:
        name = STATUS_NAMES.get(message.code, "an error")
        raise IppError(f"the printer refused Get-Printer-Attributes: {name} (0x{message.code:04X})", status=message.code)
    return message.values(PRINTER_ATTRIBUTES)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        print("usage: python ipp.py ipp://host:631/ipp/print", file=sys.stderr)
        sys.exit(2)
    h, p, path_ = split_uri(sys.argv[1])
    try:
        for key, vals in sorted(get_printer_attributes(h, p, path_, 5.0).items()):
            print(f"{key}: {vals if len(vals) != 1 else vals[0]!r}")
    except IppError as err:
        print(err.message, file=sys.stderr)
        sys.exit(1)
