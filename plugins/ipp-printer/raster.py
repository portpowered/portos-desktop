"""Turns a PNG into one page of PWG raster (PWG 5102.4), the page format
every IPP Everywhere printer accepts. Standard library only (zlib).

The image is scaled to fit the page inside a quarter-inch margin, keeping
its proportions, and centered. Transparent parts print as white (the
paper). The page is drawn at the printer's resolution, so its lines are
encoded from the image's own pixels with PWG's run-length compression:
the work grows with the size of the image, not of the page.

Not supported: interlaced (Adam7) PNGs, and the single transparent color
of a gray or RGB PNG (``tRNS`` without a palette), which prints as that
color.
"""

import re
import struct
import zlib
from typing import Dict, List, Optional, Tuple

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
MAX_PIXELS = 6_000_000
MAX_SIDE = 16384
MARGIN_INCHES = 0.25
SRGB, SGRAY = 19, 18  # cupsColorSpace values PWG raster uses
HEADER_BYTES = 1796


class ImageError(ValueError):
    """A document this module cannot turn into a page."""


class RasterTooLarge(ImageError):
    """The pages would be larger than the caller allows."""


class Image:
    """Decoded pixels: ``channels`` is 1 (gray) or 3 (RGB), 8 bits each,
    already composited on white; ``rows`` holds one bytes per row."""

    def __init__(self, width: int, height: int, channels: int, rows: List[bytes]) -> None:
        self.width = width
        self.height = height
        self.channels = channels
        self.rows = rows


# --- PNG --------------------------------------------------------------------

# Allowed bit depths for each color type (PNG section 11.2.2).
_DEPTHS = {0: (1, 2, 4, 8, 16), 2: (8, 16), 3: (1, 2, 4, 8), 4: (8, 16), 6: (8, 16)}
_SAMPLES = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}


def png_size(data: bytes) -> Tuple[int, int]:
    """(width, height) from a PNG's header."""
    if not data.startswith(PNG_SIGNATURE) or len(data) < 24 or data[12:16] != b"IHDR":
        raise ImageError("not a PNG image")
    return struct.unpack("!II", data[16:24])


def _swar_add(a: int, b: int, low: int, high: int) -> int:
    """Byte-wise a + b mod 256 of two rows held as big integers."""
    return ((a & low) + (b & low)) ^ ((a ^ b) & high)


def _unfilter(raw: bytes, height: int, stride: int, bpp: int) -> List[bytearray]:
    """Undoes the per-row filters (PNG section 9). None, Sub and Up run on
    whole rows as big integers; Average and Paeth go byte by byte."""
    low = int.from_bytes(b"\x7f" * stride, "big")
    high = int.from_bytes(b"\x80" * stride, "big")
    shift = 8 * bpp
    rows: List[bytearray] = []
    prev = bytearray(stride)
    pos = 0
    for _ in range(height):
        kind = raw[pos]
        line = bytearray(raw[pos + 1 : pos + 1 + stride])
        pos += 1 + stride
        if kind == 0:
            pass
        elif kind == 1:  # Sub: a running sum of each byte with the one a pixel before
            x = int.from_bytes(line, "big")
            step = shift
            while step < 8 * stride:
                x = _swar_add(x, x >> step, low, high)
                step *= 2
            line = bytearray(x.to_bytes(stride, "big"))
        elif kind == 2:  # Up
            x = _swar_add(int.from_bytes(line, "big"), int.from_bytes(prev, "big"), low, high)
            line = bytearray(x.to_bytes(stride, "big"))
        elif kind == 3:  # Average
            for i in range(stride):
                left = line[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif kind == 4:  # Paeth
            for i in range(stride):
                if i >= bpp:
                    a, c = line[i - bpp], prev[i - bpp]
                else:
                    a = c = 0
                b = prev[i]
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                if pa <= pb and pa <= pc:
                    predictor = a
                elif pb <= pc:
                    predictor = b
                else:
                    predictor = c
                line[i] = (line[i] + predictor) & 0xFF
        else:
            raise ImageError(f"PNG row filter {kind} does not exist")
        rows.append(line)
        prev = line
    return rows


_EXPANSIONS: Dict[Tuple[int, bool], List[bytes]] = {}


def _expand(line: bytes, depth: int, width: int, scale: bool) -> bytes:
    """One byte per sample from 1-, 2- or 4-bit samples; ``scale`` maps a
    gray level onto 0-255 (palette indices stay as they are)."""
    table = _EXPANSIONS.get((depth, scale))
    if table is None:
        per, top = 8 // depth, (1 << depth) - 1
        table = []
        for byte in range(256):
            values = [(byte >> (8 - depth * (k + 1))) & top for k in range(per)]
            table.append(bytes(v * 255 // top if scale else v for v in values))
        _EXPANSIONS[(depth, scale)] = table
    return b"".join(table[b] for b in line)[:width]


def _on_white(color: bytes, alpha: bytes, channels: int) -> bytes:
    """Color samples composited over white with their alpha."""
    if alpha.count(255) == len(alpha):
        return color
    out = bytearray(color)
    for i, a in enumerate(alpha):
        if a != 255:
            for k in range(i * channels, i * channels + channels):
                out[k] = (out[k] * a + 255 * (255 - a) + 127) // 255
    return bytes(out)


def _interleave(planes: List[bytes]) -> bytes:
    out = bytearray(len(planes[0]) * len(planes))
    for k, plane in enumerate(planes):
        out[k :: len(planes)] = plane
    return bytes(out)


def decode_png(data: bytes) -> Image:
    """Decodes a PNG into 8-bit gray or RGB on white. Raises ImageError."""
    width, height = png_size(data)
    pos = 8
    header: Optional[Tuple[int, ...]] = None
    palette = b""
    transparency = b""
    compressed = []
    while True:
        if pos + 8 > len(data):
            raise ImageError("the PNG ends before its IEND chunk")
        (length,) = struct.unpack("!I", data[pos : pos + 4])
        kind = data[pos + 4 : pos + 8]
        body = data[pos + 8 : pos + 8 + length]
        if len(body) != length or pos + 12 + length > len(data):
            raise ImageError("a PNG chunk is truncated")
        (crc,) = struct.unpack("!I", data[pos + 8 + length : pos + 12 + length])
        if zlib.crc32(kind + body) != crc:
            raise ImageError(f"the PNG's {kind.decode('latin-1')} chunk is damaged")
        pos += 12 + length
        if kind == b"IHDR":
            header = struct.unpack("!IIBBBBB", body)
        elif kind == b"PLTE":
            palette = body
        elif kind == b"tRNS":
            transparency = body
        elif kind == b"IDAT":
            compressed.append(body)
        elif kind == b"IEND":
            break
    if header is None:
        raise ImageError("the PNG has no header")
    _, _, depth, color_type, compression, filtering, interlace = header
    if color_type not in _DEPTHS or depth not in _DEPTHS[color_type] or compression or filtering:
        raise ImageError(f"PNG color type {color_type} with {depth}-bit samples does not exist")
    if interlace:
        raise ImageError("interlaced PNGs are not supported; save the image without interlacing")
    if not (0 < width <= MAX_SIDE and 0 < height <= MAX_SIDE) or width * height > MAX_PIXELS:
        raise ImageError(f"the image is {width}x{height}; at most {MAX_PIXELS // 1_000_000} million pixels and {MAX_SIDE} on a side can be printed")
    if color_type == 3 and (not palette or len(palette) % 3):
        raise ImageError("the PNG has no valid palette")

    samples = _SAMPLES[color_type]
    stride = (width * samples * depth + 7) // 8
    bpp = max(1, samples * depth // 8)
    expected = height * (stride + 1)
    inflater = zlib.decompressobj()
    try:
        raw = inflater.decompress(b"".join(compressed), expected)
    except zlib.error as e:
        raise ImageError(f"the PNG's image data is damaged: {e}") from None
    if len(raw) < expected:
        raise ImageError("the PNG's image data is truncated")

    if color_type == 3:
        entries = len(palette) // 3
        alpha = transparency[:entries] + b"\xff" * (entries - len(transparency[:entries]))
        colors = _on_white(palette[:entries * 3], alpha, 3)
        tables = [bytes(colors[3 * (i % entries) + k] if i < entries else 0 for i in range(256)) for k in range(3)]
        gray = all(colors[3 * i] == colors[3 * i + 1] == colors[3 * i + 2] for i in range(entries))

    rows = []
    for line in _unfilter(raw, height, stride, bpp):
        if depth == 16:
            line = bytearray(line[0::2])  # the high byte of each sample
        if color_type == 0:
            rows.append(_expand(line, depth, width, True) if depth < 8 else bytes(line))
        elif color_type == 2:
            rows.append(bytes(line))
        elif color_type == 3:
            indices = _expand(line, depth, width, False) if depth < 8 else bytes(line)
            rows.append(indices.translate(tables[0]) if gray else _interleave([indices.translate(t) for t in tables]))
        elif color_type == 4:
            rows.append(_on_white(bytes(line[0::2]), bytes(line[1::2]), 1))
        else:
            rows.append(_on_white(_interleave([bytes(line[0::4]), bytes(line[1::4]), bytes(line[2::4])]), bytes(line[3::4]), 3))
    channels = 1 if color_type in (0, 4) or (color_type == 3 and gray) else 3
    return Image(width, height, channels, rows)


def to_rgb(image: Image) -> Image:
    """A gray image as RGB."""
    if image.channels == 3:
        return image
    return Image(image.width, image.height, 3, [_interleave([row, row, row]) for row in image.rows])


def to_gray(image: Image) -> Image:
    """An RGB image as gray (Rec. 601 luma)."""
    if image.channels == 1:
        return image
    rows = []
    for row in image.rows:
        r, g, b = row[0::3], row[1::3], row[2::3]
        rows.append(bytes((77 * r[i] + 150 * g[i] + 29 * b[i] + 128) >> 8 for i in range(len(r))))
    return Image(image.width, image.height, 1, rows)


# --- PWG raster -------------------------------------------------------------

_MEDIA_SIZE = re.compile(r"_(\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)(in|mm)$")


def media_points(media: str) -> Tuple[float, float]:
    """(width, height) in points of a PWG self-describing media name, such
    as ``na_letter_8.5x11in`` or ``iso_a4_210x297mm``."""
    match = _MEDIA_SIZE.search(media)
    if not match:
        raise ImageError(f"the size of media {media!r} is not in its name")
    w, h, unit = float(match.group(1)), float(match.group(2)), match.group(3)
    factor = 72.0 if unit == "in" else 72.0 / 25.4
    return w * factor, h * factor


def _spans(source: int, target: int) -> List[int]:
    """How many target pixels each source pixel covers (nearest neighbor)."""
    return [(i + 1) * target // source - i * target // source for i in range(source)]


def _packbits(runs: List[Tuple[bytes, int]], out: bytearray) -> None:
    """PWG's pixel runs: a control byte of 0-127 repeats the next pixel
    that many times plus one; 129-255 is 257 minus a count of 2-128
    literal pixels that follow."""
    literal: List[bytes] = []

    def flush() -> None:
        if len(literal) == 1:
            out.append(0)
        elif literal:
            out.append(257 - len(literal))
        for px in literal:
            out += px
        literal.clear()

    for px, n in runs:
        if n == 1:
            literal.append(px)
            if len(literal) == 128:
                flush()
            continue
        flush()
        while n > 0:
            k = min(n, 128)
            if k == 1:
                literal.append(px)
            else:
                out.append(k - 1)
                out += px
            n -= k
    flush()


def _line(row: Optional[bytes], spans: List[int], channels: int, left: int, page_width: int) -> bytes:
    """One page line: white, the scaled row, white."""
    white = b"\xff" * channels
    runs: List[Tuple[bytes, int]] = []

    def add(px: bytes, n: int) -> None:
        if n <= 0:
            return
        if runs and runs[-1][0] == px:
            runs[-1] = (px, runs[-1][1] + n)
        else:
            runs.append((px, n))

    if row is None:
        add(white, page_width)
    else:
        add(white, left)
        drawn = 0
        for i, n in enumerate(spans):
            if n:
                add(row[i * channels : (i + 1) * channels], n)
                drawn += n
        add(white, page_width - left - drawn)
    out = bytearray()
    _packbits(runs, out)
    return bytes(out)


def _header(
    media: str, points: Tuple[float, float], dpi: int, width: int, height: int, channels: int, box: Tuple[int, int, int, int], pages: int
) -> bytes:
    h = bytearray(HEADER_BYTES)
    h[0:9] = b"PwgRaster"
    struct.pack_into("!II", h, 276, dpi, dpi)  # HWResolution
    struct.pack_into("!II", h, 352, round(points[0]), round(points[1]))  # PageSize
    struct.pack_into("!II", h, 372, width, height)  # cupsWidth, cupsHeight
    struct.pack_into("!IIII", h, 384, 8, 8 * channels, width * channels, 0)  # bits per color and pixel, bytes per line, chunky
    struct.pack_into("!I", h, 400, SGRAY if channels == 1 else SRGB)
    struct.pack_into("!I", h, 420, channels)  # cupsNumColors
    # cupsInteger: TotalPageCount, CrossFeedTransform, FeedTransform,
    # ImageBox left, top, right, bottom, AlternatePrimary.
    struct.pack_into("!IIIIIIII", h, 452, pages, 1, 1, *box, 0x00FFFFFF)
    name = media.encode()[:63]
    h[1732 : 1732 + len(name)] = name  # cupsPageSizeName
    return bytes(h)


def pwg_raster(image: Image, media: str, dpi: int, copies: int = 1, max_bytes: Optional[int] = None) -> bytes:
    """PWG raster (``image/pwg-raster``) with the image fitted and centered
    on ``media`` at ``dpi``, once per copy: some printers ignore the copies
    attribute for raster jobs. Gray images give sgray_8 pages, color images
    srgb_8. Raises RasterTooLarge when the pages would exceed
    ``max_bytes``."""
    points = media_points(media)
    width, height = round(points[0] * dpi / 72), round(points[1] * dpi / 72)
    margin = round(MARGIN_INCHES * dpi)
    area_w, area_h = max(1, width - 2 * margin), max(1, height - 2 * margin)
    scale = min(area_w / image.width, area_h / image.height)
    drawn_w = max(1, min(area_w, int(image.width * scale)))
    drawn_h = max(1, min(area_h, int(image.height * scale)))
    left, top = (width - drawn_w) // 2, (height - drawn_h) // 2
    columns = _spans(image.width, drawn_w)

    out = bytearray(_header(media, points, dpi, width, height, image.channels, (left, top, left + drawn_w, top + drawn_h), copies))
    # Each page row: None for white, else the image row it shows.
    sources: List[Optional[int]] = [None] * top
    sources += [y * image.height // drawn_h for y in range(drawn_h)]
    sources += [None] * (height - top - drawn_h)
    encoded = {}
    previous: Optional[bytes] = None
    repeat = 0
    for source in sources:
        key = -1 if source is None else source
        line = encoded.get(key)
        if line is None:
            line = _line(None if source is None else image.rows[source], columns, image.channels, left, width)
            encoded = {key: line}  # rows are visited in order; keep only the last
        if line == previous and repeat < 256:
            repeat += 1
            continue
        if previous is not None:
            out.append(repeat - 1)
            out += previous
        previous, repeat = line, 1
    if previous is not None:
        out.append(repeat - 1)
        out += previous
    if max_bytes is not None and len(out) * copies > max_bytes:
        mib = len(out) * copies / (1024 * 1024)
        raise RasterTooLarge(f"{copies} {'copy' if copies == 1 else 'copies'} of this image make {mib:.0f} MiB of raster, more than {max_bytes // (1024 * 1024)} MiB")
    return b"RaS2" + bytes(out) * copies
