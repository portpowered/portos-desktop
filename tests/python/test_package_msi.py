"""The Windows installer (`packaging/windows/portos.wxs` and
`scripts/package_msi.py`, release plan §6).

Reads the WiX source as XML and stages from a fake build directory, so it
runs on any host: every File comes from a staged file and every staged
file is installed, ids are unique, the GUIDs are fixed and valid, and the
version and manufacturer reach WiX. Where `wix` is installed it builds
the MSI. Installing it (I14, test plan §8 Windows checks) needs a clean
Windows VM and is not automated yet.
"""

import contextlib
import io
import re
import shutil
import sys
import tempfile
import unittest
import unittest.mock
import xml.etree.ElementTree as ET
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts"))
import package_msi  # noqa: E402

NS = {"w": "http://wixtoolset.org/schemas/v4/wxs"}
GUID = re.compile(r"[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}")


def run(*args):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = package_msi.main(list(args))
    return code, out.getvalue(), err.getvalue()


class WxsTests(unittest.TestCase):
    def setUp(self):
        self.wxs = ET.parse(package_msi.WXS).getroot()

    def test_the_package_is_per_machine_with_a_fixed_upgrade_code(self):
        package = self.wxs.find("w:Package", NS)
        self.assertEqual(package.get("Scope"), "perMachine")
        self.assertRegex(package.get("UpgradeCode"), GUID)
        self.assertEqual(package.get("UpgradeCode"), "3793FB18-9A39-4646-B791-7D26384BC349", "never change the UpgradeCode")
        self.assertEqual((package.get("Version"), package.get("Manufacturer")), ("$(var.Version)", "$(var.Manufacturer)"))
        self.assertEqual(package.find("w:MajorUpgrade", NS).get("AllowSameVersionUpgrades"), "yes")
        program_files = package.find("w:StandardDirectory", NS)
        self.assertEqual(program_files.get("Id"), "ProgramFiles64Folder")
        self.assertEqual(program_files.find("w:Directory", NS).get("Name"), "PortOS")

    def test_every_file_is_staged_and_every_staged_file_is_installed(self):
        sources = [f.get("Source") for f in self.wxs.iter(f"{{{NS['w']}}}File")]
        self.assertTrue(all(s.startswith("$(var.Stage)\\") for s in sources), sources)
        installed = sorted(s[len("$(var.Stage)\\") :].replace("\\", "/") for s in sources)
        self.assertEqual(installed, [p for p, _ in package_msi.contents(Path("build"))])
        # Each File sits in the directory its staged path names.
        parent = {c: p for p in self.wxs.iter() for c in p}
        directories = {d.get("Id"): d for d in self.wxs.iter(f"{{{NS['w']}}}Directory")}

        def path_of(directory_id):
            """The directory's path below Program Files\\PortOS."""
            node, names = directories[directory_id], []
            while node.get("Id") != "INSTALLFOLDER":
                names.append(node.get("Name"))
                node = parent[node]
            return "/".join(reversed(names))

        for component in self.wxs.iter(f"{{{NS['w']}}}Component"):
            file = component.find("w:File", NS)
            if file is None:
                continue
            directory = component.get("Directory") or parent[component].get("Directory")
            staged = file.get("Source")[len("$(var.Stage)\\") :].replace("\\", "/")
            self.assertEqual(path_of(directory), staged.rpartition("/")[0], staged)
            self.assertEqual(file.get("KeyPath"), "yes", staged)

    def test_ids_are_unique_and_the_path_component_has_a_fixed_guid(self):
        ids = [e.get("Id") for e in self.wxs.iter() if e.get("Id") and not e.tag.endswith("Ref")]
        self.assertEqual(len(ids), len(set(ids)), ids)
        path = next(c for c in self.wxs.iter(f"{{{NS['w']}}}Component") if c.get("Id") == "SystemPath")
        self.assertRegex(path.get("Guid"), GUID)
        env = path.find("w:Environment", NS)
        self.assertEqual(
            {k: env.get(k) for k in ("Name", "Value", "Part", "System", "Permanent")},
            {"Name": "PATH", "Value": "[INSTALLFOLDER]", "Part": "last", "System": "yes", "Permanent": "no"},
        )
        referenced = {r.get("Id") for r in self.wxs.iter() if r.tag.endswith("Ref")}
        defined = {e.get("Id") for e in self.wxs.iter() if e.tag.endswith(("ComponentGroup", "Component")) and e.get("Id")}
        self.assertEqual(referenced, defined)


class StagerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.build = self.tmp / "target" / "release"
        self.build.mkdir(parents=True)
        workers = ("portos-computer-use-worker.exe", "portos-rtc-receiver-worker.exe", "portos-agent-worker.exe", "portos-avatar.exe")
        for name in ("portos.exe", "portosw.exe", *workers):
            (self.build / name).write_bytes(b"MZ " + name.encode())

    def test_msi_versions(self):
        self.assertEqual(package_msi.msi_version("1.2.3"), "1.2.3")
        self.assertEqual(package_msi.msi_version("1.2.3-rc.1"), "1.2.3")
        for bad in ("1.2", "v1.2.3", "256.0.0", "1.2.65536", "1.2.3+build"):
            with self.assertRaises(ValueError, msg=bad):
                package_msi.msi_version(bad)

    def test_the_files_are_staged_and_wix_gets_the_variables(self):
        staged = package_msi.stage(self.build, self.tmp / "work")
        self.assertEqual(
            sorted(p.relative_to(staged).as_posix() for p in staged.rglob("*") if p.is_file()),
            [p for p, _ in package_msi.contents(self.build)],
        )
        self.assertEqual((staged / "portos.managed").read_bytes(), b"msi\n")
        self.assertEqual((staged / "portosw.exe").read_bytes(), b"MZ portosw.exe")
        # The agent's avatar window is installed beside its worker.
        agent = sorted(p.relative_to(staged).as_posix() for p in (staged / "plugins" / "agent").rglob("*") if p.is_file())
        expected = ["bin/portos-agent-worker.exe", "bin/portos-avatar.exe", "config.schema.json", "plugin.toml"]
        self.assertEqual(agent, ["plugins/agent/" + p for p in expected])
        cmd = package_msi.wix_command(staged, "1.2.3-rc.1", "Example Inc.", Path("o.msi"))
        self.assertEqual(cmd[:4], ["wix", "build", "-arch", "x64"])
        defines = [cmd[i + 1] for i, a in enumerate(cmd) if a == "-d"]
        self.assertEqual(defines, [f"Stage={staged}", "Version=1.2.3", "Manufacturer=Example Inc."])
        self.assertEqual(cmd[-2:], ["o.msi", str(package_msi.WXS)])
        for bad in ("", " ", "Two\nLines"):
            with self.assertRaises(ValueError):
                package_msi.wix_command(staged, "1.2.3", bad, Path("o.msi"))

    def test_main_needs_a_manufacturer_and_wix_and_the_build(self):
        target = str(self.tmp / "target")
        with unittest.mock.patch.dict("os.environ", {"PORTOS_MSI_MANUFACTURER": ""}):
            code, _, err = run("--target-dir", target, "--manufacturer", "")
        self.assertEqual((code, "--manufacturer" in err), (2, True))
        with unittest.mock.patch("shutil.which", return_value=None):
            code, _, err = run("--target-dir", target, "--manufacturer", "Example Inc.")
        self.assertEqual((code, "WiX toolset" in err), (2, True))
        code, out, err = run("--target-dir", target, "--stage-only")
        self.assertEqual(code, 0, err)
        self.assertEqual(Path(out.strip()), self.tmp / "target" / "msi" / "windows-x64")
        (self.build / "portosw.exe").unlink()
        code, _, err = run("--target-dir", target, "--stage-only")
        self.assertEqual((code, "portosw.exe" in err), (1, True))

    @unittest.skipUnless(shutil.which("wix"), "the WiX toolset is not installed")
    def test_wix_builds_it(self):
        out = self.tmp / "dist"
        code, stdout, err = run("--target-dir", str(self.tmp / "target"), "--out", str(out), "--version", "1.2.3", "--manufacturer", "Example Inc.")
        self.assertEqual(code, 0, err)
        msi = Path(stdout.strip())
        self.assertEqual(msi.name, "portos-1.2.3-windows-x64.msi")
        self.assertTrue(msi.read_bytes().startswith(b"\xd0\xcf\x11\xe0"), "an MSI is an OLE compound file")
        self.assertIn(msi.name, (out / "SHA256SUMS").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
