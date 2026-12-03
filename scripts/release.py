"""Release steps that need no signing keys (release plan §5–§6, test plan
§9 R01 and R08). The release workflow (.github/workflows/release.yml)
runs them; each also runs locally.

    python scripts/release.py check-tag v0.1.0
        The tag names the workspace version, and CHANGELOG.md has a section
        for it with a "Security and privacy" part (release plan §7).

    python scripts/release.py notes 0.1.0 [--out FILE]
        Prints that CHANGELOG.md section: the release notes.

    python scripts/release.py collect OUT DIR...
        Copies the archives from each per-target DIR into OUT and merges
        their SHA256SUMS lines; every line is checked first.

    python scripts/release.py manifest OUT --gates DIR --commit SHA [--version V]
        Writes OUT/evidence.json: the commit, every archive with its
        SHA-256, the gate results per target from DIR/*.json, and what is
        not shipped yet (scripts/release-gates.json). Fails when an archive
        or a required gate result is missing, skipped or failed.

    python scripts/release.py metadata DIR [--version V] [--expires-days N]
        Writes DIR/release.json from DIR/SHA256SUMS: the update metadata
        `portos update --from` verifies (release plan §3, test plan I19).
        Debian packages are left out; APT updates those.
        Release engineering signs its exact bytes with the release key into
        release.json.sig, in the protected signing environment; this script
        never sees a key.

A gate result file is {"target": "windows-x64", "gates": {"rust-tests":
"pass", ...}}, written by each target's job. Results are "pass", "fail"
or "skip"; only "pass" passes.

Exit codes: 0 done, 1 a check failed, 2 usage.
"""

import argparse
import time
import hashlib
import json
import re
import shutil
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import package  # noqa: E402

GATES_FILE = Path(__file__).resolve().parent / "release-gates.json"


class Failed(Exception):
    """A check failed; the message says why."""


def workspace_version(cargo_toml: Path) -> str:
    text = cargo_toml.read_text(encoding="utf-8")
    table = re.search(r"^\[workspace\.package\]\s*$(.*?)(?=^\[|\Z)", text, re.M | re.S)
    found = re.search(r'^version\s*=\s*"([^"]+)"', table.group(1) if table else "", re.M)
    if not found:
        raise Failed(f"{cargo_toml}: no [workspace.package] version")
    return found.group(1)


def changelog_section(changelog: Path, version: str) -> str:
    """The body of `## [version]` in a Keep a Changelog file."""
    text = changelog.read_text(encoding="utf-8")
    heading = re.search(rf"^## \[{re.escape(version)}\][^\n]*\n", text, re.M)
    if not heading:
        raise Failed(f"{changelog.name} has no section for {version}; add `## [{version}] - <date>`")
    rest = text[heading.end():]
    end = re.search(r"^## \[", rest, re.M)
    body = (rest[: end.start()] if end else rest).strip()
    # Link reference definitions at the end of the file are not notes.
    body = re.sub(r"(\n\[[^\]]+\]: \S+)+\s*$", "", body).strip()
    if not body:
        raise Failed(f"the {version} section of {changelog.name} is empty")
    return body


def check_tag(tag: str, root: Path = REPO) -> str:
    if not re.fullmatch(r"v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", tag):
        raise Failed(f"{tag!r} is not a release tag like v1.2.3 or v1.2.3-beta.1")
    version = tag[1:]
    expected = workspace_version(root / "Cargo.toml")
    if version != expected:
        raise Failed(f"tag {tag} does not match the workspace version {expected}")
    body = changelog_section(root / "CHANGELOG.md", version)
    # Release plan §7: every change to permissions, data retention, network
    # behaviour or cloud sharing is called out.
    if not re.search(r"^### Security and privacy\s*$", body, re.M):
        raise Failed(f"the {version} section of CHANGELOG.md has no `### Security and privacy` part")
    return version


INSTALLER_KINDS = {".pkg": "pkg", ".msi": "msi"}
SBOM_SUFFIX = ".cdx.json"  # scripts/sbom.py, one per target


def collect(out: Path, sources) -> list:
    """Copies archives and merges SHA256SUMS; returns the archive names."""
    out.mkdir(parents=True, exist_ok=True)
    lines = {}
    for source in sources:
        problems = package.verify(source)
        if problems:
            raise Failed(f"{source}: " + "; ".join(problems))
        for line in (source / "SHA256SUMS").read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            digest, name = line.split("  ", 1)
            if lines.get(name, digest) != digest:
                raise Failed(f"{name} has two different checksums")
            lines[name] = digest
            shutil.copyfile(source / name, out / name)
    if not lines:
        raise Failed("no archives to collect")
    sums = "".join(f"{lines[name]}  {name}\n" for name in sorted(lines))
    (out / "SHA256SUMS").write_text(sums, encoding="utf-8", newline="\n")
    return sorted(lines)


def manifest(out: Path, gates_dir: Path, commit: str, version: str, config_file: Path = GATES_FILE) -> dict:
    config = json.loads(config_file.read_text(encoding="utf-8"))
    out.mkdir(parents=True, exist_ok=True)
    problems = package.verify(out)
    artifacts = []
    for line in (out / "SHA256SUMS").read_text(encoding="utf-8").splitlines() if (out / "SHA256SUMS").exists() else []:
        digest, name = line.split("  ", 1)
        deb = re.fullmatch(r"portos_[^_]+_([a-z0-9]+)\.deb", name)
        if deb:
            kind, target = "deb", f"linux-{deb.group(1)}"
        elif name.endswith(SBOM_SUFFIX):
            kind, target = "sbom", next((t for t in config["targets"] if name.endswith(f"-{t}{SBOM_SUFFIX}")), None)
        else:
            # Installers name their target like archives do; only archives count as the target's archive.
            kind = INSTALLER_KINDS.get(Path(name).suffix, "archive")
            target = next((t for t in config["targets"] if f"-{t}." in name), None)
        artifacts.append({"name": name, "kind": kind, "sha256": digest, "target": target, "signed": False})
    results = {}
    for file in sorted(gates_dir.glob("*.json")):
        data = json.loads(file.read_text(encoding="utf-8"))
        results.setdefault(data["target"], {}).update(data["gates"])
    gates = {}
    for target in config["targets"]:
        if not any(a["target"] == target and a["kind"] == "archive" for a in artifacts):
            problems.append(f"no archive for {target}")
        if not any(a["target"] == target and a["kind"] == "sbom" for a in artifacts):
            problems.append(f"no SBOM for {target}")
        gates[target] = {}
        for gate in config["gates"]:
            status = results.get(target, {}).get(gate, "missing")
            gates[target][gate] = status
            if status != "pass":
                problems.append(f"{target}: required gate {gate} is {status}")
    evidence = {
        "version": version,
        "commit": commit,
        "artifacts": artifacts,
        "gates": gates,
        "gateDescriptions": config["gates"],
        "notShipped": config["notShipped"],
        "sbom": {t: next((a["name"] for a in artifacts if a["target"] == t and a["kind"] == "sbom"), None) for t in config["targets"]},
        "provenance": None,
        "approval": None,
        "passed": not problems,
        "problems": problems,
    }
    (out / "evidence.json").write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8", newline="\n")
    return evidence


def release_metadata(out: Path, version: str, expires_days: int, now: float = None) -> dict:
    """release.json for `portos update`: every archive by platform."""
    if expires_days < 1:
        raise Failed("--expires-days must be at least 1")
    problems = package.verify(out)
    if problems:
        raise Failed("; ".join(problems))
    archives = {}
    for line in (out / "SHA256SUMS").read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        digest, name = line.split("  ", 1)
        if name.endswith((".deb", SBOM_SUFFIX, *INSTALLER_KINDS)):
            continue  # APT and the installers update their own installs, not `portos update`; an SBOM is not installed
        found = re.fullmatch(rf"portos-{re.escape(version)}-([a-z0-9]+-[a-z0-9]+)\.(zip|tar\.gz)", name)
        if not found:
            raise Failed(f"{name} is not a portos {version} archive")
        archives[found.group(1)] = {"name": name, "sha256": digest}
    if not archives:
        raise Failed("no archives in SHA256SUMS")
    now = time.time() if now is None else now
    metadata = {"product": "portos", "version": version, "expires": int(now) + expires_days * 86400, "archives": archives}
    # The signature covers these exact bytes; never rewrite the file after signing.
    (out / "release.json").write_text(json.dumps(metadata, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n")
    return metadata


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("check-tag", help="check a release tag against the version and changelog")
    p.add_argument("tag")
    p = sub.add_parser("notes", help="print a version's CHANGELOG.md section")
    p.add_argument("version")
    p.add_argument("--out", type=Path)
    p = sub.add_parser("collect", help="merge per-target archives and SHA256SUMS")
    p.add_argument("out", type=Path)
    p.add_argument("sources", type=Path, nargs="+")
    p = sub.add_parser("manifest", help="write the evidence manifest; fail on a missing or failed gate")
    p.add_argument("out", type=Path)
    p.add_argument("--gates", type=Path, required=True)
    p.add_argument("--commit", required=True)
    p.add_argument("--version")
    p = sub.add_parser("metadata", help="write release.json, the update metadata to sign")
    p.add_argument("out", type=Path)
    p.add_argument("--version")
    p.add_argument("--expires-days", type=int, default=90)
    args = parser.parse_args(argv)
    try:
        if args.command == "check-tag":
            print(f"release: {args.tag} matches version {check_tag(args.tag)} and CHANGELOG.md")
        elif args.command == "notes":
            notes = changelog_section(REPO / "CHANGELOG.md", args.version) + "\n"
            if args.out:
                args.out.write_text(notes, encoding="utf-8", newline="\n")
            else:
                sys.stdout.write(notes)
        elif args.command == "collect":
            names = collect(args.out, args.sources)
            print(f"release: collected {len(names)} archives into {args.out}")
        elif args.command == "manifest":
            version = args.version or workspace_version(REPO / "Cargo.toml")
            evidence = manifest(args.out, args.gates, args.commit, version)
            for problem in evidence["problems"]:
                print(f"release: {problem}", file=sys.stderr)
            if not evidence["passed"]:
                return 1
            print(f"release: every required gate passed; wrote {args.out / 'evidence.json'}")
        elif args.command == "metadata":
            version = args.version or workspace_version(REPO / "Cargo.toml")
            metadata = release_metadata(args.out, version, args.expires_days)
            print(f"release: wrote {args.out / 'release.json'} for {', '.join(sorted(metadata['archives']))}; sign it into release.json.sig")
    except Failed as e:
        print(f"release: {e}", file=sys.stderr)
        return 1
    except (OSError, ValueError, KeyError) as e:
        print(f"release: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
