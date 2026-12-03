"""Builds the standalone `portos` CLI archive for this platform from a cargo
build (release plan §6), and records its checksum in SHA256SUMS.

    cargo build --workspace --release
    python scripts/package.py --profile release

Writes ``dist/portos-<version>-<platform>.zip`` on Windows and ``.tar.gz``
elsewhere, and adds or replaces its line in ``dist/SHA256SUMS``. The
archive is unsigned: signing, notarization, SBOM and provenance belong to
the release workflow (release plan §5). Archives are reproducible: entries
are sorted and timestamped with ``SOURCE_DATE_EPOCH`` (default 1980-01-01).

Layout (one top-level directory, named like the archive):

    portos[.exe]                     the CLI, daemon, app-server and MCP server
    plugins/computer-use/            the bundled plugin, ready for
        plugin.toml                  `portos plugin install --from`
        config.schema.json
        bin/portos-computer-use-worker[.exe]
    README.md, LICENSE*              from the repository root

Exit codes: 0 written, 1 a build output is missing, 2 usage.
"""

import argparse
import gzip
import hashlib
import io
import os
import platform
import subprocess
import sys
import tarfile
import time
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
EXE = ".exe" if os.name == "nt" else ""
PLATFORMS = ("windows-x64", "macos-arm64", "macos-x64", "linux-amd64", "linux-arm64")


def host_platform() -> str:
    system = {"win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
    machine = platform.machine().lower()
    arch = {"amd64": "x64", "x86_64": "x64", "arm64": "arm64", "aarch64": "arm64"}.get(machine, machine)
    if system == "linux" and arch == "x64":
        arch = "amd64"
    return f"{system}-{arch}"


def contents(build: Path):
    """(archive path, source file, executable) for every file, sorted."""
    plugin = REPO / "crates/portos-computer-use/plugin"
    files = [
        (f"portos{EXE}", build / f"portos{EXE}", True),
        ("plugins/computer-use/plugin.toml", plugin / "plugin.toml", False),
        ("plugins/computer-use/config.schema.json", plugin / "config.schema.json", False),
        (f"plugins/computer-use/bin/portos-computer-use-worker{EXE}", build / f"portos-computer-use-worker{EXE}", True),
        ("README.md", REPO / "README.md", False),
    ]
    files += [(p.name, p, False) for p in sorted(REPO.glob("LICENSE*")) if p.is_file()]
    return sorted(files)


def write_zip(path: Path, root: str, files, mtime: float) -> None:
    stamp = time.gmtime(max(mtime, 315532800))[:6]  # Zip cannot store dates before 1980.
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, source, executable in files:
            info = zipfile.ZipInfo(f"{root}/{name}", stamp)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = (0o100755 if executable else 0o100644) << 16
            z.writestr(info, source.read_bytes())


def write_tar(path: Path, root: str, files, mtime: float) -> None:
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as t:
        for name, source, executable in files:
            data = source.read_bytes()
            info = tarfile.TarInfo(f"{root}/{name}")
            info.size = len(data)
            info.mode = 0o755 if executable else 0o644
            info.mtime = int(mtime)
            info.uname = info.gname = ""
            t.addfile(info, io.BytesIO(data))
    # A fixed gzip header (no name, fixed time) keeps the archive reproducible.
    with open(path, "wb") as out, gzip.GzipFile(filename="", mode="wb", fileobj=out, mtime=int(mtime)) as gz:
        gz.write(raw.getvalue())


def record_checksum(sums: Path, archive: Path) -> str:
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    lines = sums.read_text(encoding="utf-8").splitlines() if sums.exists() else []
    lines = [line for line in lines if not line.endswith(f"  {archive.name}")]
    lines.append(f"{digest}  {archive.name}")
    sums.write_text("\n".join(sorted(lines, key=lambda l: l.split("  ", 1)[-1])) + "\n", encoding="utf-8", newline="\n")
    return digest


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="Build the standalone portos CLI archive.")
    parser.add_argument("--profile", default="release", help="cargo profile to package (default release)")
    parser.add_argument("--target-dir", type=Path, default=Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target")))
    parser.add_argument("--out", type=Path, default=REPO / "dist", help="output directory (default dist)")
    parser.add_argument("--platform", default=None, help=f"archive platform name (default this host; one of {', '.join(PLATFORMS)})")
    args = parser.parse_args(argv)

    name = args.platform or host_platform()
    if name not in PLATFORMS:
        print(f"package: unknown platform {name!r}; pass --platform with one of {', '.join(PLATFORMS)}", file=sys.stderr)
        return 2
    # --platform only names the archive: the binaries are this host's build.
    if name.split("-")[0] != host_platform().split("-")[0]:
        print(f"package: cannot package {name} on {host_platform()}; build and package on that system", file=sys.stderr)
        return 2
    build = args.target_dir / args.profile
    files = contents(build)
    missing = [str(source) for _, source, _ in files if not source.is_file()]
    if missing:
        print(f"package: missing {', '.join(missing)}; run `cargo build --workspace{' --release' if args.profile == 'release' else ''}` first", file=sys.stderr)
        return 1
    version = subprocess.run([str(build / f"portos{EXE}"), "--version"], capture_output=True, text=True, check=True).stdout.split()[-1]
    root = f"portos-{version}-{name}"
    mtime = float(os.environ.get("SOURCE_DATE_EPOCH", 315532800))
    args.out.mkdir(parents=True, exist_ok=True)
    if name.startswith("windows"):
        archive = args.out / f"{root}.zip"
        write_zip(archive, root, files, mtime)
    else:
        archive = args.out / f"{root}.tar.gz"
        write_tar(archive, root, files, mtime)
    digest = record_checksum(args.out / "SHA256SUMS", archive)
    print(archive)
    print(f"package: sha256 {digest}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
