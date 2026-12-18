"""Tests for the Windows tray app part of install.sh, run with stubbed Windows tools."""

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INSTALL = (ROOT / "install.sh").read_text()
PROGRAM = b"MZ\x90\x00 pretend windows program"


def tray_sections():
    start = INSTALL.index("# ─── Tray app (macOS)")
    end = INSTALL.index("# ─── Merge settings.json")
    return INSTALL[start:end]


def shell_functions(*names):
    pattern = r"^ *{}\(\) \{{.*?^ *\}}$"
    return "\n".join(re.search(pattern.format(n), INSTALL, re.S | re.M).group(0) for n in names)


STUBS = r"""
info() { echo "INFO $*"; }
ok() { echo "OK $*"; }
warn() { echo "WARN $*"; }
sleep() { :; }
date() { echo 20260101000000; }
cygpath() { if [ "$1" = -m ]; then printf '%s\n' "$2"; else printf '%s\n' "$2"; fi; }
powershell() {
    echo "powershell target=${WTRAY_TARGET:-} $*" >> "$CALLS"
    case " $* " in
        *" - "*) cat >> "$SCRIPTLOG"; [ -f "$PIDFILE" ] && cat "$PIDFILE"; return 0 ;;
    esac
}
taskkill() { echo "taskkill $*" >> "$CALLS"; }
with_spinner() { shift; "$@"; }
reg() {
    echo "reg $*" >> "$CALLS"
    case "$1" in
        add) printf "%s" "$8" > "$REGFILE" ;;
        query) [ -s "$REGFILE" ] || return 1
               printf '\r\n    CtxGuard    REG_SZ    %s\r\n' "$(cat "$REGFILE")" ;;
        delete) rm -f "$REGFILE" ;;
    esac
}
"""


class WindowsTrayInstall(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.home = self.tmp / "home"
        self.local = self.tmp / "local"
        self.state = self.home / ".claude" / "context-guard"
        self.manifest = self.state / "installed-tray.sha256"
        self.calls = self.tmp / "calls.log"
        self.regfile = self.tmp / "reg.txt"
        self.build = self.tmp / "build"
        self.build.mkdir()
        self.install_dir = self.local / "Programs" / "CtxGuard"
        self.exe = self.install_dir / "CtxGuard.exe"

    def run_wtray(self, *calls, extra_env=None, with_tray="true"):
        script = "\n".join(
            [
                "set -euo pipefail",
                f'HOME="{self.home}"',
                f'LOCALAPPDATA="{self.local}"',
                f'STATE_DIR="{self.state}"',
                f'CLONE_DIR="{self.tmp / "clone"}"',
                f"WITH_TRAY={with_tray}",
                shell_functions("file_sha", "mixed_path", "windows_path", "is_windows"),
                STUBS,
                tray_sections(),
                *calls,
            ]
        )
        env = {
            **os.environ,
            "CALLS": str(self.calls),
            "REGFILE": str(self.regfile),
            "SCRIPTLOG": str(self.tmp / "script.log"),
            "PIDFILE": str(self.tmp / "pids.txt"),
            **(extra_env or {}),
        }
        result = subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=env)
        return result.returncode, result.stdout + result.stderr

    def make_program(self, name="CtxGuard.exe", payload=PROGRAM):
        path = self.build / name
        path.write_bytes(payload)
        return path

    def calls_text(self):
        return self.calls.read_text() if self.calls.exists() else ""

    def install_ours(self):
        source = self.make_program()
        code, out = self.run_wtray(f'wtray_place "{source}" "{self.install_dir}"')
        self.assertEqual(code, 0, out)

    def test_install_dir_comes_from_localappdata(self):
        code, out = self.run_wtray("wtray_install_dir")
        self.assertEqual(code, 0, out)
        self.assertEqual(out.strip(), f"{self.local}/Programs/CtxGuard")

    def test_install_dir_falls_back_to_home_appdata(self):
        code, out = self.run_wtray("LOCALAPPDATA=''", "wtray_install_dir")
        self.assertEqual(code, 0, out)
        self.assertEqual(out.strip(), f"{self.home}/AppData/Local/Programs/CtxGuard")

    def test_place_copies_the_program_and_records_its_checksum(self):
        self.install_ours()
        self.assertEqual(self.exe.read_bytes(), PROGRAM)
        sha, path = self.manifest.read_text().rstrip("\n").split("  ", 1)
        self.assertEqual(path, str(self.exe))
        self.assertEqual(len(sha), 64)

    def test_place_replaces_a_program_this_installer_put_there(self):
        self.install_ours()
        newer = self.make_program(payload=PROGRAM + b" v2")
        code, out = self.run_wtray(f'wtray_place "{newer}" "{self.install_dir}"')
        self.assertEqual(code, 0, out)
        self.assertEqual(self.exe.read_bytes(), PROGRAM + b" v2")
        self.assertFalse((self.state / ".stale").exists())

    def test_place_moves_a_foreign_program_aside(self):
        self.install_dir.mkdir(parents=True)
        self.exe.write_bytes(b"MZ someone else")
        source = self.make_program()
        code, out = self.run_wtray(f'wtray_place "{source}" "{self.install_dir}"')
        self.assertEqual(code, 0, out)
        self.assertEqual(self.exe.read_bytes(), PROGRAM)
        stale = list((self.state / ".stale").iterdir())
        self.assertEqual([p.read_bytes() for p in stale], [b"MZ someone else"])
        self.assertIn("was not installed by this installer", out)

    def test_place_kills_the_running_tree_of_the_installed_program_by_pid(self):
        self.install_ours()
        self.calls.write_text("")
        (self.tmp / "pids.txt").write_text("4242\r\n77\r\n")
        source = self.make_program()
        code, out = self.run_wtray(f'wtray_place "{source}" "{self.install_dir}"')
        self.assertEqual(code, 0, out)
        self.assertIn("taskkill /PID 4242 /T /F", self.calls_text())
        self.assertIn("taskkill /PID 77 /T /F", self.calls_text())
        self.assertNotIn("/IM", self.calls_text())

    def test_the_process_search_compares_long_paths_and_escapes_quotes(self):
        code, out = self.run_wtray('wtray_pids "C:/Users/o\'brien/CtxGuard.exe"')
        self.assertEqual(code, 0, out)
        script = (self.tmp / "script.log").read_text()
        self.assertIn("GetLongPathName", script)
        self.assertIn("$t = Long 'C:/Users/o''brien/CtxGuard.exe'", script)
        self.assertIn("Get-Process -Name CtxGuard", script)

    def test_a_failed_move_puts_the_old_program_back(self):
        self.install_ours()
        newer = self.make_program(payload=PROGRAM + b" v2")
        failing_mv = 'mv() { case "$1" in *.CtxGuard.exe.new) return 1 ;; esac; command mv "$@"; }'
        code, out = self.run_wtray(failing_mv, f'wtray_place "{newer}" "{self.install_dir}"')
        self.assertNotEqual(code, 0)
        self.assertEqual(self.exe.read_bytes(), PROGRAM)
        self.assertFalse((self.install_dir / ".CtxGuard.exe.old").exists())
        self.assertFalse((self.install_dir / ".CtxGuard.exe.new").exists())
        recorded = self.manifest.read_text().split("  ")[0]
        self.assertEqual(len(recorded), 64)

    def test_the_old_program_is_dropped_only_after_the_new_one_is_in_place(self):
        self.install_ours()
        newer = self.make_program(payload=PROGRAM + b" v2")
        code, out = self.run_wtray(f'wtray_place "{newer}" "{self.install_dir}"')
        self.assertEqual(code, 0, out)
        self.assertEqual(self.exe.read_bytes(), PROGRAM + b" v2")
        self.assertFalse((self.install_dir / ".CtxGuard.exe.old").exists())

    def test_autostart_stores_the_quoted_path_under_the_run_key(self):
        code, out = self.run_wtray(f'wtray_autostart_set "{self.exe}"')
        self.assertEqual(code, 0, out)
        self.assertIn(
            "reg add HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run /v CtxGuard",
            self.calls_text(),
        )
        self.assertEqual(self.regfile.read_text(), f'"{self.exe}"')

    def test_autostart_value_is_read_back_without_line_endings(self):
        self.regfile.write_text(f'"{self.exe}"')
        code, out = self.run_wtray("wtray_autostart_value")
        self.assertEqual(code, 0, out)
        self.assertEqual(out.strip(), f'"{self.exe}"')

    def test_autostart_remove_deletes_only_our_entry(self):
        self.install_ours()
        self.regfile.write_text(f'"{self.exe}"')
        code, out = self.run_wtray("wtray_autostart_remove")
        self.assertEqual(code, 0, out)
        self.assertFalse(self.regfile.exists())

    def test_autostart_remove_keeps_an_entry_pointing_elsewhere(self):
        self.install_ours()
        self.regfile.write_text('"C:/Other/CtxGuard.exe"')
        code, out = self.run_wtray("wtray_autostart_remove")
        self.assertEqual(code, 0, out)
        self.assertTrue(self.regfile.exists())

    def test_unpack_accepts_one_program_with_an_mz_header(self):
        archive = self.make_zip({"CtxGuard.exe": PROGRAM})
        code, out = self.run_wtray(f'wtray_unpack "{archive}" "{self.tmp / "out"}"')
        self.assertEqual(code, 0, out)
        self.assertEqual((self.tmp / "out" / "CtxGuard.exe").read_bytes(), PROGRAM)

    def test_unpack_rejects_extra_files(self):
        archive = self.make_zip({"CtxGuard.exe": PROGRAM, "extra.txt": b"x"})
        code, out = self.run_wtray(f'wtray_unpack "{archive}" "{self.tmp / "out"}"')
        self.assertNotEqual(code, 0)
        self.assertIn("rejected", out)

    def test_unpack_rejects_a_file_that_is_not_a_program(self):
        archive = self.make_zip({"CtxGuard.exe": b"#!/bin/sh\n"})
        code, out = self.run_wtray(f'wtray_unpack "{archive}" "{self.tmp / "out"}"')
        self.assertNotEqual(code, 0)
        self.assertIn("rejected", out)

    def test_unpack_rejects_a_wrong_name(self):
        archive = self.make_zip({"Other.exe": PROGRAM})
        code, out = self.run_wtray(f'wtray_unpack "{archive}" "{self.tmp / "out"}"')
        self.assertNotEqual(code, 0)

    def test_start_launches_through_powershell_and_prints_the_overflow_hint(self):
        code, out = self.run_wtray(f'wtray_start "{self.exe}"', 'echo "started=$TRAY_STARTED"')
        self.assertEqual(code, 0, out)
        self.assertIn("Start-Process", self.calls_text())
        self.assertIn("started=true", out)
        self.assertIn("^ overflow", out)

    def test_no_tray_flag_skips_everything(self):
        code, out = self.run_wtray("install_windows_tray", with_tray="false")
        self.assertEqual(code, 0, out)
        self.assertIn("Tray app skipped", out)
        self.assertEqual(self.calls_text(), "")

    def test_no_tray_environment_variable_skips_everything(self):
        code, out = self.run_wtray("install_windows_tray", extra_env={"CTX_GUARD_NO_TRAY": "1"})
        self.assertEqual(code, 0, out)
        self.assertIn("Tray app skipped", out)
        self.assertFalse(self.exe.exists())

    def test_remove_stops_unregisters_and_deletes_the_program(self):
        self.install_ours()
        self.regfile.write_text(f'"{self.exe}"')
        code, out = self.run_wtray("remove_windows_tray")
        self.assertEqual(code, 0, out)
        self.assertFalse(self.exe.exists())
        self.assertFalse(self.regfile.exists())
        self.assertFalse(self.manifest.exists())
        self.assertLess(
            self.calls_text().index("reg delete"), self.calls_text().index("powershell")
        )

    def test_remove_leaves_a_program_that_changed_since_install(self):
        self.install_ours()
        self.exe.write_bytes(b"MZ edited")
        code, out = self.run_wtray("remove_windows_tray")
        self.assertEqual(code, 0, out)
        self.assertTrue(self.exe.exists())
        self.assertIn("changed since it was installed", out)

    def make_zip(self, files):
        import zipfile

        archive = self.tmp / "tray.zip"
        with zipfile.ZipFile(archive, "w") as handle:
            for name, data in files.items():
                handle.writestr(name, data)
        return archive


class WindowsTrayDispatch(unittest.TestCase):
    def test_install_and_remove_hand_over_on_windows(self):
        self.assertRegex(
            INSTALL,
            r"install_tray_app\(\) \{\n\s+is_windows && \{ install_windows_tray; return 0; \}",
        )
        self.assertRegex(
            INSTALL,
            r"remove_tray_app\(\) \{\n\s+is_windows && \{ remove_windows_tray; return 0; \}",
        )

    def test_unzip_is_missing_falls_back_to_expand_archive(self):
        self.assertIn("Expand-Archive", INSTALL)


class PackerScript(unittest.TestCase):
    def pack(self, payload):
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        exe = tmp / "ctx-guard-desktop.exe"
        exe.write_bytes(payload)
        out = tmp / "dist"
        out.mkdir()
        result = subprocess.run(
            ["bash", str(ROOT / "scripts" / "package-tray-windows.sh"), str(exe), str(out)],
            capture_output=True,
            text=True,
        )
        return result, out

    def test_packs_a_program_as_ctxguard_exe(self):
        import zipfile

        result, out = self.pack(b"MZ" + b"\0" * 1_100_000)
        self.assertEqual(result.returncode, 0, result.stderr)
        with zipfile.ZipFile(out / "ctx-guard-tray-windows.zip") as handle:
            self.assertEqual(handle.namelist(), ["CtxGuard.exe"])

    def test_rejects_a_file_that_is_not_a_program(self):
        result, out = self.pack(b"#!/bin/sh\n" + b"\0" * 1_100_000)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((out / "ctx-guard-tray-windows.zip").exists())

    def test_rejects_a_tiny_program(self):
        result, _ = self.pack(b"MZ small")
        self.assertNotEqual(result.returncode, 0)


class ReleaseWorkflow(unittest.TestCase):
    def setUp(self):
        self.text = (ROOT / ".github" / "workflows" / "auto-release.yml").read_text()

    def test_windows_tray_asset_is_built_attested_and_required(self):
        self.assertIn("tray-windows:", self.text)
        self.assertIn("scripts/package-tray-windows.sh", self.text)
        self.assertGreaterEqual(self.text.count("ctx-guard-tray-windows.zip"), 3)

    def test_windows_job_matches_only_its_own_asset_name(self):
        self.assertIn("contains(needs.plan.outputs.missing, '\"tray-windows\"')", self.text)

    def test_publish_waits_for_the_windows_job(self):
        needs = re.findall(r"needs: \[([^\]]*)\]", self.text)
        self.assertTrue(any("tray-windows" in item for item in needs))


if __name__ == "__main__":
    unittest.main()
