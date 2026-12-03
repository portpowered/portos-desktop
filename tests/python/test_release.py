"""Release steps (`scripts/release.py`, release plan §5–§6, test plan R01
and R08): tag and changelog checks, release notes, merging per-target
archives and the evidence manifest that fails on a missing gate.

Needs no cargo build: archives here are stand-in bytes.
"""

import contextlib
import hashlib
import io
import json
import sys
import shutil
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts"))
import release  # noqa: E402

CHANGELOG = """# Changelog

## [Unreleased]

### Added

- Something new.

## [1.2.0] - 2026-11-01

### Added

- The gateway connection.

### Security and privacy

- Connects to the device gateway.

## [1.1.0] - 2026-10-01

### Added

- Linking.

[1.2.0]: https://example.invalid/1.2.0
"""


COMMIT = "0123456789abcdef0123456789abcdef01234567"
REPOSITORY = "https://github.com/example/portos-desktop"


def run(*args):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = release.main(list(args))
    return code, out.getvalue(), err.getvalue()


def target_dir(root: Path, target: str, content: bytes = b"archive") -> Path:
    """A per-target release directory as scripts/package.py leaves it."""
    d = root / target
    d.mkdir(parents=True)
    name = f"portos-1.2.0-{target}.zip"
    (d / name).write_bytes(content + target.encode())
    sbom = f"portos-1.2.0-{target}.cdx.json"
    (d / sbom).write_bytes(b'{"bomFormat": "CycloneDX"}')
    lines = [f"{hashlib.sha256((d / f).read_bytes()).hexdigest()}  {f}\n" for f in sorted((sbom, name))]
    (d / "SHA256SUMS").write_text("".join(lines), encoding="utf-8")
    return d


class ChangelogAndTag(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        (self.root / "CHANGELOG.md").write_text(CHANGELOG, encoding="utf-8")
        (self.root / "Cargo.toml").write_text('[workspace]\nmembers = []\n\n[workspace.package]\nversion = "1.2.0"\n', encoding="utf-8")

    def tearDown(self):
        self.tmp.cleanup()

    def test_notes_are_the_version_section_without_link_definitions(self):
        body = release.changelog_section(self.root / "CHANGELOG.md", "1.2.0")
        self.assertTrue(body.startswith("### Added\n\n- The gateway connection."))
        self.assertIn("### Security and privacy", body)
        self.assertNotIn("1.1.0", body)
        self.assertNotIn("example.invalid", release.changelog_section(self.root / "CHANGELOG.md", "1.1.0"))

    def test_a_tag_must_match_the_version_and_call_out_security(self):
        self.assertEqual(release.check_tag("v1.2.0", self.root), "1.2.0")
        for tag, why in [
            ("1.2.0", "not a release tag"),
            ("v1.3.0", "does not match the workspace version 1.2.0"),
        ]:
            with self.subTest(tag=tag), self.assertRaisesRegex(release.Failed, why):
                release.check_tag(tag, self.root)
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.1.0"\n', encoding="utf-8")
        with self.assertRaisesRegex(release.Failed, "no `### Security and privacy` part"):
            release.check_tag("v1.1.0", self.root)
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.4.0"\n', encoding="utf-8")
        with self.assertRaisesRegex(release.Failed, "no section for 1.4.0"):
            release.check_tag("v1.4.0", self.root)

    def test_the_repository_changelog_has_an_unreleased_section(self):
        code, out, _ = run("notes", "Unreleased")
        self.assertEqual(code, 0)
        self.assertIn("### Security and privacy", out)


class CollectAndManifest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.targets = ["windows-x64", "macos-arm64", "linux-amd64"]
        self.sources = [target_dir(self.root / "in", t) for t in self.targets]
        self.dist = self.root / "dist"
        self.gates = self.root / "gates"
        self.gates.mkdir()

    def tearDown(self):
        self.tmp.cleanup()

    def write_gates(self, target, **results):
        gates = {"rust-tests": "pass", "python-tests": "pass", "package": "pass"} | results
        (self.gates / f"{target}.json").write_text(json.dumps({"target": target, "gates": gates}), encoding="utf-8")

    def test_collect_merges_checksums_and_refuses_a_bad_archive(self):
        self.assertEqual(len(release.collect(self.dist, self.sources)), 6)
        lines = (self.dist / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
        self.assertEqual(
            [line.split("  ")[1] for line in lines], sorted(f"portos-1.2.0-{t}.{ext}" for t in self.targets for ext in ("zip", "cdx.json"))
        )

        tampered = target_dir(self.root / "bad", "linux-amd64")
        (tampered / "portos-1.2.0-linux-amd64.zip").write_bytes(b"changed")
        code, _, err = run("collect", str(self.root / "out2"), str(tampered))
        self.assertEqual(code, 1)
        self.assertIn("portos-1.2.0-linux-amd64.zip", err)

    def test_the_manifest_records_every_artifact_and_gate(self):
        release.collect(self.dist, self.sources)
        for target in self.targets:
            self.write_gates(target)
        self.assertEqual(run("provenance", str(self.dist), "--commit", COMMIT, "--repository", REPOSITORY, "--ref", "refs/tags/v1.2.0")[0], 0)
        code, _, err = run("manifest", str(self.dist), "--gates", str(self.gates), "--commit", COMMIT, "--version", "1.2.0")
        self.assertEqual(code, 0, err)
        evidence = json.loads((self.dist / "evidence.json").read_text(encoding="utf-8"))
        self.assertTrue(evidence["passed"])
        self.assertEqual(evidence["commit"], COMMIT)
        self.assertEqual({a["target"] for a in evidence["artifacts"]}, set(self.targets))
        self.assertTrue(all(not a["signed"] and len(a["sha256"]) == 64 for a in evidence["artifacts"]))
        # Each target's SBOM is recorded by kind and named in `sbom`.
        self.assertEqual(evidence["sbom"], {t: f"portos-1.2.0-{t}.cdx.json" for t in self.targets})
        self.assertEqual(sorted(a["kind"] for a in evidence["artifacts"]), ["archive"] * 3 + ["sbom"] * 3)
        # Unshipped features are named, never recorded as passing.
        self.assertIn("installers", evidence["notShipped"]["install"])
        self.assertNotIn("install", evidence["gates"]["windows-x64"])
        self.assertIsNone(evidence["approval"])
        self.assertEqual(evidence["provenance"]["name"], "provenance.intoto.json")
        self.assertFalse(evidence["provenance"]["signed"])

    def test_update_metadata_names_every_archive_by_platform(self):
        release.collect(self.dist, self.sources)
        metadata = release.release_metadata(self.dist, "1.2.0", 30, now=1_000_000)
        self.assertEqual(metadata["product"], "portos")
        self.assertEqual(metadata["expires"], 1_000_000 + 30 * 86400)
        self.assertEqual(set(metadata["archives"]), set(self.targets))
        sums = dict(reversed(line.split("  ")) for line in (self.dist / "SHA256SUMS").read_text(encoding="utf-8").splitlines())
        for target, entry in metadata["archives"].items():
            self.assertEqual(entry["name"], f"portos-1.2.0-{target}.zip")
            self.assertEqual(entry["sha256"], sums[entry["name"]])
        self.assertEqual(json.loads((self.dist / "release.json").read_text(encoding="utf-8")), metadata)

        code, _, err = run("metadata", str(self.dist), "--version", "1.3.0")
        self.assertEqual(code, 1)
        self.assertIn("is not a portos 1.3.0 archive", err)

    def test_a_debian_package_is_recorded_but_is_not_an_archive(self):
        linux = self.sources[2]
        deb = linux / "portos_1.2.0_amd64.deb"
        deb.write_bytes(b"deb")
        self.assertIn("portos_1.2.0_amd64.deb is not listed in SHA256SUMS", release.package.verify(linux))
        release.package.record_checksum(linux / "SHA256SUMS", deb)
        release.collect(self.dist, self.sources)
        for target in self.targets:
            self.write_gates(target)
        release.provenance(self.dist, COMMIT, REPOSITORY, "refs/tags/v1.2.0")
        evidence = release.manifest(self.dist, self.gates, COMMIT, "1.2.0")
        self.assertTrue(evidence["passed"], evidence["problems"])
        kinds = {a["name"]: (a["kind"], a["target"]) for a in evidence["artifacts"]}
        self.assertEqual(kinds["portos_1.2.0_amd64.deb"], ("deb", "linux-amd64"))
        # APT updates a package install, so release.json leaves the .deb out.
        metadata = release.release_metadata(self.dist, "1.2.0", 30, now=0)
        self.assertEqual(metadata["archives"]["linux-amd64"]["name"], "portos-1.2.0-linux-amd64.zip")

        # A .deb alone does not stand in for the target's archive.
        only_deb = self.root / "only-deb"
        only_deb.mkdir()
        shutil.copyfile(deb, only_deb / deb.name)
        release.package.record_checksum(only_deb / "SHA256SUMS", only_deb / deb.name)
        evidence = release.manifest(only_deb, self.gates, COMMIT, "1.2.0")
        self.assertIn("no archive for linux-amd64", evidence["problems"])

    def test_installers_are_recorded_by_kind_but_are_not_archives(self):
        windows, macos = self.sources[0], self.sources[1]
        for directory, name in ((windows, "portos-1.2.0-windows-x64.msi"), (macos, "portos-1.2.0-macos-arm64.pkg")):
            (directory / name).write_bytes(name.encode())
            self.assertIn(f"{name} is not listed in SHA256SUMS", release.package.verify(directory))
            release.package.record_checksum(directory / "SHA256SUMS", directory / name)
        release.collect(self.dist, self.sources)
        for target in self.targets:
            self.write_gates(target)
        release.provenance(self.dist, COMMIT, REPOSITORY, "refs/tags/v1.2.0")
        evidence = release.manifest(self.dist, self.gates, COMMIT, "1.2.0")
        self.assertTrue(evidence["passed"], evidence["problems"])
        kinds = {a["name"]: (a["kind"], a["target"]) for a in evidence["artifacts"]}
        self.assertEqual(kinds["portos-1.2.0-windows-x64.msi"], ("msi", "windows-x64"))
        self.assertEqual(kinds["portos-1.2.0-macos-arm64.pkg"], ("pkg", "macos-arm64"))
        metadata = release.release_metadata(self.dist, "1.2.0", 30, now=0)
        self.assertEqual(metadata["archives"]["windows-x64"]["name"], "portos-1.2.0-windows-x64.zip")
        self.assertEqual(metadata["archives"]["macos-arm64"]["name"], "portos-1.2.0-macos-arm64.zip")

        # An installer alone does not stand in for the target's archive.
        only = self.root / "only-installer"
        only.mkdir()
        shutil.copyfile(macos / "portos-1.2.0-macos-arm64.pkg", only / "portos-1.2.0-macos-arm64.pkg")
        release.package.record_checksum(only / "SHA256SUMS", only / "portos-1.2.0-macos-arm64.pkg")
        evidence = release.manifest(only, self.gates, COMMIT, "1.2.0")
        self.assertIn("no archive for macos-arm64", evidence["problems"])

    def test_provenance_names_every_file_and_the_commit(self):
        release.collect(self.dist, self.sources)
        statement = release.provenance(self.dist, COMMIT, REPOSITORY + "/", "refs/tags/v1.2.0", run=REPOSITORY + "/actions/runs/1")
        written = json.loads((self.dist / "provenance.intoto.json").read_text(encoding="utf-8"))
        self.assertEqual(statement, written)
        self.assertEqual((written["_type"], written["predicateType"]), ("https://in-toto.io/Statement/v1", "https://slsa.dev/provenance/v1"))
        sums = dict(reversed(line.split("  ")) for line in (self.dist / "SHA256SUMS").read_text(encoding="utf-8").splitlines())
        self.assertEqual({s["name"]: s["digest"]["sha256"] for s in written["subject"]}, sums)
        build = written["predicate"]["buildDefinition"]
        self.assertEqual(build["resolvedDependencies"], [{"uri": f"git+{REPOSITORY}@refs/tags/v1.2.0", "digest": {"gitCommit": COMMIT}}])
        self.assertEqual(build["externalParameters"]["workflow"]["path"], ".github/workflows/release.yml")
        self.assertEqual(written["predicate"]["runDetails"]["metadata"], {"invocationId": REPOSITORY + "/actions/runs/1"})
        self.assertEqual(release.check_provenance(self.dist, COMMIT), [])

        # It must match: another commit, or a file added after it, fails the manifest.
        self.assertIn("is for commit", release.check_provenance(self.dist, "f" * 40)[0])
        extra = self.dist / "portos-1.2.0-linux-arm64.zip"
        extra.write_bytes(b"late")
        release.package.record_checksum(self.dist / "SHA256SUMS", extra)
        self.assertEqual(release.check_provenance(self.dist, COMMIT), ["provenance.intoto.json does not name exactly the files in SHA256SUMS"])
        for target in self.targets:
            self.write_gates(target)
        evidence = release.manifest(self.dist, self.gates, COMMIT, "1.2.0")
        self.assertIn("provenance.intoto.json does not name exactly the files in SHA256SUMS", evidence["problems"])
        self.assertIsNone(evidence["provenance"])

        for args, message in [
            (["--commit", "abc123", "--repository", REPOSITORY], "full git commit SHA"),
            (["--commit", COMMIT, "--repository", "http://example.com/x"], "https:// URL"),
        ]:
            code, _, err = run("provenance", str(self.dist), *args, "--ref", "refs/tags/v1.2.0")
            self.assertEqual(code, 1, args)
            self.assertIn(message, err)
        (self.dist / "provenance.intoto.json").unlink()
        self.assertEqual(release.check_provenance(self.dist, COMMIT), ["no provenance.intoto.json"])

    def test_a_skipped_failed_or_missing_gate_fails_the_release(self):
        release.collect(self.dist, self.sources[:2])
        self.write_gates("windows-x64", **{"python-tests": "skip"})
        self.write_gates("macos-arm64", package="fail")
        code, _, err = run("manifest", str(self.dist), "--gates", str(self.gates), "--commit", COMMIT, "--version", "1.2.0")
        self.assertEqual(code, 1)
        for problem in [
            "windows-x64: required gate python-tests is skip",
            "macos-arm64: required gate package is fail",
            "linux-amd64: required gate rust-tests is missing",
            "no archive for linux-amd64",
            "no SBOM for linux-amd64",
            "no provenance.intoto.json",
        ]:
            self.assertIn(problem, err)
        evidence = json.loads((self.dist / "evidence.json").read_text(encoding="utf-8"))
        self.assertFalse(evidence["passed"])


if __name__ == "__main__":
    unittest.main()
