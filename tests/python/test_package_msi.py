"""The Windows installer (`packaging/windows/portos.wxs` and
`scripts/package_msi.py`, release plan §6).

Reads the WiX source as XML and stages from a fake build directory, so it
runs on any host: every File comes from a staged file and every staged
file is installed, ids are unique, the GUIDs are fixed and valid, the
install is per user (no UAC), and the version, icon and manufacturer
reach WiX. Where `wix` is installed it builds the MSI and runs the
Windows Installer validation (ICE) rules on it.

Installing it (I14, test plan §8 Windows checks) runs only where
PORTOS_MSI_INSTALL_TEST=1 is set: the release workflow's Windows runner.
It installs silently (`/qn LAUNCH=0`) for the runner's user, checks the
files, the Start-menu shortcut, the Run value and the user PATH, then
uninstalls and checks they are gone. PORTOS_MSI names the MSI to install
(the release one); without it the test builds one from fake binaries.
Never set PORTOS_MSI_INSTALL_TEST on a machine whose Port OS you use.
"""

import contextlib
import io
import os
import re
import shutil
import subprocess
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
W = f"{{{NS['w']}}}"
GUID = re.compile(r"[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}")
RUN_KEY = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run"
WORKERS = ("portos-computer-use-worker.exe", "portos-rtc-receiver-worker.exe", "portos-agent-worker.exe", "portos-avatar.exe")


def run(*args):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = package_msi.main(list(args))
    return code, out.getvalue(), err.getvalue()


def fake_build(build: Path):
    build.mkdir(parents=True)
    for name in ("portos.exe", "portosw.exe", "portos-tray.exe", *WORKERS):
        (build / name).write_bytes(b"MZ " + name.encode())


class WxsTests(unittest.TestCase):
    def setUp(self):
        self.wxs = ET.parse(package_msi.WXS).getroot()
        self.package = self.wxs.find("w:Package", NS)

    def component(self, component_id):
        return next(c for c in self.wxs.iter(f"{W}Component") if c.get("Id") == component_id)

    def test_the_package_is_per_user_with_a_fixed_upgrade_code(self):
        package = self.package
        self.assertEqual(package.get("Scope"), "perUser", "no administrator rights, no UAC prompt")
        self.assertRegex(package.get("UpgradeCode"), GUID)
        self.assertEqual(package.get("UpgradeCode"), "3793FB18-9A39-4646-B791-7D26384BC349", "never change the UpgradeCode")
        self.assertEqual((package.get("Version"), package.get("Manufacturer")), ("$(var.Version)", "$(var.Manufacturer)"))
        self.assertEqual(package.find("w:MajorUpgrade", NS).get("AllowSameVersionUpgrades"), "yes")
        # %LOCALAPPDATA%\Programs\PortOS.
        local = next(d for d in package.findall("w:StandardDirectory", NS) if d.get("Id") == "LocalAppDataFolder")
        programs = local.find("w:Directory", NS)
        self.assertEqual(programs.get("Name"), "Programs")
        self.assertEqual(programs.find("w:Directory", NS).get("Name"), "PortOS")
        self.assertEqual(programs.find("w:Directory", NS).get("Id"), "INSTALLFOLDER")
        # Compressed, in one embedded cabinet; no wizard pages (no UI element).
        self.assertEqual(package.get("Compressed"), "yes")
        self.assertEqual(package.find("w:MediaTemplate", NS).get("EmbedCab"), "yes")
        self.assertEqual([e for e in self.wxs.iter() if e.tag.startswith(W + "UI")], [])
        # Nothing per machine.
        roots = {r.get("Root") for r in self.wxs.iter(f"{W}RegistryValue")} | {r.get("Root") for r in self.wxs.iter(f"{W}RegistrySearch")}
        self.assertEqual(roots, {"HKCU"})

    def test_every_file_is_staged_and_every_staged_file_is_installed(self):
        sources = [f.get("Source") for f in self.wxs.iter(f"{W}File")]
        self.assertTrue(all(s.startswith("$(var.Stage)\\") for s in sources), sources)
        installed = sorted(s[len("$(var.Stage)\\") :].replace("\\", "/") for s in sources)
        self.assertEqual(installed, [p for p, _ in package_msi.contents(Path("build"))])
        # Each File sits in the directory its staged path names.
        parent = {c: p for p in self.wxs.iter() for c in p}
        directories = {d.get("Id"): d for d in self.wxs.iter(f"{W}Directory")}

        def path_of(directory_id):
            """The directory's path below %LOCALAPPDATA%\\Programs\\PortOS."""
            node, names = directories[directory_id], []
            while node.get("Id") != "INSTALLFOLDER":
                names.append(node.get("Name"))
                node = parent[node]
            return "/".join(reversed(names))

        for component in self.wxs.iter(f"{W}Component"):
            file = component.find("w:File", NS)
            if file is None:
                continue
            directory = component.get("Directory") or parent[component].get("Directory")
            staged = file.get("Source")[len("$(var.Stage)\\") :].replace("\\", "/")
            self.assertEqual(path_of(directory), staged.rpartition("/")[0], staged)
            # A per-user component's key path is an HKCU value (ICE38), so
            # its GUID is fixed.
            self.assertIsNone(file.get("KeyPath"), staged)
            key = component.find("w:RegistryValue", NS)
            self.assertEqual((key.get("Root"), key.get("KeyPath")), ("HKCU", "yes"), staged)
            self.assertRegex(component.get("Guid") or "", GUID, staged)
        # Every folder is removed on uninstall (ICE64).
        removed = {r.get("Directory") for r in self.wxs.iter(f"{W}RemoveFolder")}
        self.assertEqual(removed, set(directories))

    def test_ids_and_guids_are_unique_and_the_path_is_the_users(self):
        ids = [e.get("Id") for e in self.wxs.iter() if e.get("Id") and not e.tag.endswith("Ref")]
        self.assertEqual(len(ids), len(set(ids)), ids)
        guids = [c.get("Guid") for c in self.wxs.iter(f"{W}Component") if c.get("Guid")]
        self.assertTrue(all(GUID.fullmatch(g) for g in guids), guids)
        self.assertEqual(len(guids), len(set(guids)), guids)
        env = self.component("UserPath").find("w:Environment", NS)
        self.assertEqual(
            {k: env.get(k) for k in ("Name", "Value", "Part", "System", "Permanent")},
            {"Name": "PATH", "Value": "[INSTALLFOLDER]", "Part": "last", "System": "no", "Permanent": "no"},
        )
        referenced = {r.get("Id") for r in self.wxs.iter() if r.tag.endswith(("ComponentRef", "ComponentGroupRef"))}
        defined = {e.get("Id") for e in self.wxs.iter() if e.tag.endswith(("ComponentGroup", "Component")) and e.get("Id")}
        self.assertEqual(referenced, defined)

    def test_the_shortcut_and_start_at_sign_in_run_the_tray(self):
        shortcut = self.component("StartMenuShortcut")
        self.assertEqual(shortcut.get("Directory"), "ProgramMenuFolder")
        link = shortcut.find("w:Shortcut", NS)
        self.assertEqual((link.get("Name"), link.get("Target"), link.get("Icon")), ("Port OS", "[#portos_tray.exe]", "PortOS.ico"))
        icon = self.package.find("w:Icon", NS)
        self.assertEqual((icon.get("Id"), icon.get("SourceFile")), ("PortOS.ico", "$(var.Icon)"))
        run_value = self.component("StartAtSignIn").find("w:RegistryValue", NS)
        self.assertEqual(
            {k: run_value.get(k) for k in ("Root", "Key", "Name", "Value")},
            # The value the tray's "Start at sign-in" reads and writes.
            {"Root": "HKCU", "Key": RUN_KEY[5:], "Name": "PortOS", "Value": '"[#portos_tray.exe]"'},
        )
        # An upgrade keeps it off when the user turned it off.
        self.assertEqual(self.component("StartAtSignIn").get("Condition"), "NOT WIX_UPGRADE_DETECTED OR RUNVALUE")

    def test_the_tray_starts_after_a_ui_install_only_and_quits_before_changes(self):
        actions = {a.get("Id"): a for a in self.package.iter(f"{W}CustomAction")}
        custom = {c.get("Action"): c for c in self.package.iter(f"{W}Custom")}
        self.assertEqual(actions["LaunchTray"].get("FileRef"), "portos_tray.exe")
        self.assertEqual(actions["LaunchTray"].get("Return"), "asyncNoWait")
        launch = custom["LaunchTray"].get("Condition")
        self.assertEqual(launch, 'NOT (REMOVE~="ALL") AND ((UILevel > 3 AND NOT (LAUNCH="0")) OR LAUNCH="1")')
        self.assertEqual(custom["LaunchTray"].get("After"), "InstallFinalize")
        # Quit the tray and stop the daemon (both may not be running).
        self.assertEqual((actions["QuitTray"].get("ExeCommand"), actions["QuitTray"].get("Return")), ("--quit", "ignore"))
        self.assertEqual((actions["StopDaemon"].get("ExeCommand"), actions["StopDaemon"].get("Return")), ("stop", "ignore"))
        self.assertEqual(custom["QuitTray"].get("Before"), "InstallValidate")
        for action in actions.values():
            self.assertEqual((action.get("Execute"), action.get("Impersonate")), ("immediate", "yes"), action.get("Id"))


class StagerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.build = self.tmp / "target" / "release"
        fake_build(self.build)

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
        self.assertEqual((staged / "portos-tray.exe").read_bytes(), b"MZ portos-tray.exe")
        # The agent's avatar window is installed beside its worker.
        agent = sorted(p.relative_to(staged).as_posix() for p in (staged / "plugins" / "agent").rglob("*") if p.is_file())
        expected = ["bin/portos-agent-worker.exe", "bin/portos-avatar.exe", "config.schema.json", "plugin.toml"]
        self.assertEqual(agent, ["plugins/agent/" + p for p in expected])
        cmd = package_msi.wix_command(staged, "1.2.3-rc.1", "Example Inc.", Path("o.msi"))
        self.assertEqual(cmd[:4], ["wix", "build", "-arch", "x64"])
        defines = [cmd[i + 1] for i, a in enumerate(cmd) if a == "-d"]
        self.assertEqual(defines, [f"Stage={staged}", f"Icon={package_msi.ICON}", "Version=1.2.3", "Manufacturer=Example Inc."])
        self.assertTrue(package_msi.ICON.is_file())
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
        (self.build / "portos-tray.exe").unlink()
        code, _, err = run("--target-dir", target, "--stage-only")
        self.assertEqual((code, "portos-tray.exe" in err), (1, True))

    @unittest.skipUnless(shutil.which("wix"), "the WiX toolset is not installed")
    def test_wix_builds_it(self):
        out = self.tmp / "dist"
        code, stdout, err = run("--target-dir", str(self.tmp / "target"), "--out", str(out), "--version", "1.2.3", "--manufacturer", "Example Inc.")
        self.assertEqual(code, 0, err)
        msi = Path(stdout.strip())
        self.assertEqual(msi.name, "portos-1.2.3-windows-x64.msi")
        self.assertTrue(msi.read_bytes().startswith(b"\xd0\xcf\x11\xe0"), "an MSI is an OLE compound file")
        self.assertIn(msi.name, (out / "SHA256SUMS").read_text(encoding="utf-8"))
        if os.name == "nt":
            # The Windows Installer rules: errors fail, warnings (ICE91,
            # which every per-user-only package gets) do not.
            result = subprocess.run(["wix", "msi", "validate", str(msi)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


def reg_query(key, name):
    """The data of a registry value, or None."""
    result = subprocess.run(["reg", "query", key, "/v", name], capture_output=True, text=True)
    if result.returncode != 0:
        return None
    for line in result.stdout.splitlines():
        parts = line.strip().split(None, 2)
        if len(parts) == 3 and parts[0] == name:
            return parts[2]
    return None


@unittest.skipUnless(
    os.name == "nt" and os.environ.get("PORTOS_MSI_INSTALL_TEST") == "1",
    "installs Port OS for this user: set PORTOS_MSI_INSTALL_TEST=1 on a disposable machine (the release workflow's runner)",
)
class InstallTests(unittest.TestCase):
    """Installs the MSI silently for this user, checks it, uninstalls it."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.local = Path(os.environ["LOCALAPPDATA"])
        self.folder = self.local / "Programs" / "PortOS"
        self.shortcut = Path(os.environ["APPDATA"]) / "Microsoft" / "Windows" / "Start Menu" / "Programs" / "Port OS.lnk"
        if (self.local / "PortOS").exists() or self.folder.exists() or reg_query(RUN_KEY, "PortOS") is not None:
            self.skipTest("Port OS is already installed for this user; not touching it")

    def msi(self):
        if os.environ.get("PORTOS_MSI"):
            return Path(os.environ["PORTOS_MSI"]).resolve()
        if not shutil.which("wix"):
            self.skipTest("set PORTOS_MSI, or install the WiX toolset to build one")
        fake_build(self.tmp / "target" / "release")
        code, stdout, err = run("--target-dir", str(self.tmp / "target"), "--out", str(self.tmp / "dist"), "--version", "1.2.3", "--manufacturer", "Test")
        self.assertEqual(code, 0, err)
        return Path(stdout.strip())

    def msiexec(self, *args):
        log = self.tmp / f"msiexec-{args[0][1:]}.log"
        result = subprocess.run(["msiexec", *args, "/qn", "/l*v", str(log)], capture_output=True, text=True)
        text = log.read_text(encoding="utf-16", errors="replace") if log.exists() else ""
        return result.returncode, text

    def test_a_silent_install_and_uninstall(self):
        msi = self.msi()
        code, log = self.msiexec("/i", str(msi), "LAUNCH=0")
        self.addCleanup(self.msiexec, "/x", str(msi))
        self.assertEqual(code, 0, log[-4000:])
        names = sorted(p.relative_to(self.folder).as_posix() for p in self.folder.rglob("*") if p.is_file())
        self.assertEqual(names, [p for p, _ in package_msi.contents(Path("build"))])
        self.assertTrue(self.shortcut.is_file(), self.shortcut)
        self.assertEqual(reg_query(RUN_KEY, "PortOS"), f'"{self.folder / "portos-tray.exe"}"')
        self.assertIn(str(self.folder), reg_query(r"HKCU\Environment", "Path") or "")
        # LAUNCH=0 (and /qn): the tray was not started.
        self.assertNotIn("Doing action: LaunchTray", log)

        code, log = self.msiexec("/x", str(msi))
        self.assertEqual(code, 0, log[-4000:])
        self.assertFalse(self.folder.exists(), "the install folder is removed")
        self.assertFalse(self.shortcut.exists())
        self.assertIsNone(reg_query(RUN_KEY, "PortOS"))
        self.assertNotIn(str(self.folder), reg_query(r"HKCU\Environment", "Path") or "")


if __name__ == "__main__":
    unittest.main()
