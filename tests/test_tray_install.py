"""Tests for the tray app part of install.sh and the installer hand-over to the cloned release."""

import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INSTALL = (ROOT / "install.sh").read_text()
LABEL = "com.ctxguard.tray"
BUNDLE_ID = "com.dimcher.ctx-guard"


def tray_section():
    start = INSTALL.index("# ─── Tray app (macOS)")
    end = INSTALL.index("# ─── Merge settings.json")
    return INSTALL[start:end]


def shell_functions(*names):
    pattern = r"^ *{}\(\) \{{.*?^ *\}}$"
    return "\n".join(re.search(pattern.format(n), INSTALL, re.S | re.M).group(0) for n in names)


STUBS = """
info() { echo "INFO $*"; }
ok() { echo "OK $*"; }
warn() { echo "WARN $*"; }
uname() { echo Darwin; }
launchctl() { echo "launchctl $*" >> "$CALLS"; [ "$1" != print ]; }
pkill() { echo "pkill $*" >> "$CALLS"; }
xattr() { return 1; }
sleep() { :; }
"""

PORTABLE_DITTO = """
ditto() { cp -R "$1" "$2"; }
"""

PORTABLE_BUNDLE_ID = r"""
[ -x /usr/libexec/PlistBuddy ] || tray_bundle_id() {
    sed -n 's:.*<key>CFBundleIdentifier</key><string>\([^<]*\)</string>.*:\1:p' "$1/Contents/Info.plist" 2>/dev/null
}
"""


def make_app(parent, bundle_id=BUNDLE_ID, payload=b"#!/bin/sh\nexit 0\n"):
    app = parent / "CtxGuard.app"
    (app / "Contents" / "MacOS").mkdir(parents=True)
    binary = app / "Contents" / "MacOS" / "ctx-guard-desktop"
    binary.write_bytes(payload)
    binary.chmod(0o755)
    (app / "Contents" / "Info.plist").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
        '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
        '<plist version="1.0"><dict>'
        f"<key>CFBundleIdentifier</key><string>{bundle_id}</string>"
        "<key>CFBundleExecutable</key><string>ctx-guard-desktop</string>"
        "</dict></plist>\n"
    )
    return app


class TrayHome(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home, True)
        self.system_apps = self.home / "SystemApplications"
        self.system_apps.mkdir()
        self.user_apps = self.home / "Applications"
        self.state = self.home / ".claude" / "context-guard"
        self.manifest = self.state / "installed-tray.sha256"
        self.plist = self.home / "Library" / "LaunchAgents" / f"{LABEL}.plist"
        self.calls = self.home / "calls.log"
        self.clone = self.home / "clone"
        (self.clone / "desktop").mkdir(parents=True)
        shutil.copy(ROOT / "desktop" / f"{LABEL}.plist", self.clone / "desktop")
        self.build = self.home / "build"
        self.build.mkdir()

    def run_tray(self, *calls, ditto=PORTABLE_DITTO, extra_env=None):
        script = "\n".join(
            [
                "set -euo pipefail",
                f'HOME="{self.home}"',
                f'STATE_DIR="{self.state}"',
                f'CLONE_DIR="{self.clone}"',
                "WITH_TRAY=true",
                shell_functions("file_sha"),
                STUBS,
                ditto,
                tray_section(),
                PORTABLE_BUNDLE_ID,
                f'TRAY_SYSTEM_APPS="{self.system_apps}"',
                f'TRAY_USER_APPS="{self.user_apps}"',
                *calls,
            ]
        )
        env = {**os.environ, "CALLS": str(self.calls), **(extra_env or {})}
        result = subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=env)
        return result.returncode, result.stdout + result.stderr

    def installed(self):
        return self.system_apps / "CtxGuard.app"

    def install_ours(self):
        source = make_app(self.build)
        code, out = self.run_tray(f'tray_place "{source}" "{self.system_apps}"')
        self.assertEqual(code, 0, out)
        return self.installed()


class TestOwnership(TrayHome):
    def test_a_placed_app_is_recorded_as_ours(self):
        app = self.install_ours()
        code, _ = self.run_tray(f'tray_is_ours "{app}"')
        self.assertEqual(code, 0)
        self.assertIn(str(app), self.manifest.read_text())

    def test_an_edited_app_is_no_longer_ours(self):
        app = self.install_ours()
        (app / "Contents" / "MacOS" / "ctx-guard-desktop").write_text("changed")
        code, _ = self.run_tray(f'tray_is_ours "{app}"')
        self.assertNotEqual(code, 0)

    def test_the_same_app_at_another_path_is_not_ours(self):
        self.install_ours()
        other = make_app(self.home / "elsewhere")
        code, _ = self.run_tray(f'tray_is_ours "{other}"')
        self.assertNotEqual(code, 0)

    def test_without_a_manifest_nothing_is_ours(self):
        app = make_app(self.system_apps)
        code, _ = self.run_tray(f'tray_is_ours "{app}"')
        self.assertNotEqual(code, 0)


class TestStopApp(TrayHome):
    def pkill_calls(self):
        return self.calls.read_text() if self.calls.exists() else ""

    def test_an_app_under_this_home_is_stopped(self):
        app = make_app(self.system_apps)
        code, out = self.run_tray(f'tray_stop_app "{app}"')
        self.assertEqual(code, 0, out)
        self.assertIn("pkill -f", self.pkill_calls())

    def test_an_app_outside_this_home_that_is_not_ours_is_left_running(self):
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside, True)
        app = make_app(outside)
        code, out = self.run_tray(f'tray_stop_app "{app}"')
        self.assertEqual(code, 0, out)
        self.assertNotIn("pkill", self.pkill_calls())

    def test_an_app_outside_this_home_that_this_home_installed_is_stopped(self):
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside, True)
        source = make_app(self.build)
        code, out = self.run_tray(f'tray_place "{source}" "{outside}"')
        self.assertEqual(code, 0, out)
        code, out = self.run_tray(f'tray_stop_app "{outside / "CtxGuard.app"}"')
        self.assertEqual(code, 0, out)
        self.assertIn("pkill -f", self.pkill_calls())


class TestEscapeEre(TrayHome):
    def matches(self, path, other):
        code, out = self.run_tray(
            f'pattern="^$(escape_ere "{path}")"',
            f'printf "%s" "{path}/x" | grep -Eq "$pattern"',
            f'if printf "%s" "{other}/x" | grep -Eq "$pattern"; then echo OTHER; fi',
        )
        return code, out

    def test_a_path_with_regex_characters_matches_only_itself(self):
        code, out = self.matches("/Apps/a b+(1)[x].app", "/Apps/a  b(1)x.app")
        self.assertEqual(code, 0, out)
        self.assertNotIn("OTHER", out)

    def test_the_stop_pattern_escapes_the_path(self):
        app = make_app(self.home / "Odd +(x) [y] dir")
        code, out = self.run_tray(f'tray_stop_app "{app}"')
        self.assertEqual(code, 0, out)
        self.assertIn(r"Odd \+\(x\) \[y\] dir", self.calls.read_text())


class TestPlacing(TrayHome):
    def test_an_older_copy_of_ours_is_replaced(self):
        self.install_ours()
        newer = make_app(self.home / "newer", payload=b"#!/bin/sh\necho new\n")
        code, out = self.run_tray(f'tray_place "{newer}" "{self.system_apps}"')
        self.assertEqual(code, 0, out)
        binary = self.installed() / "Contents" / "MacOS" / "ctx-guard-desktop"
        self.assertIn("echo new", binary.read_text())
        self.assertFalse((self.state / ".stale").exists())

    def assert_left_alone(self, binary_bytes):
        source = make_app(self.home / "fresh")
        code, out = self.run_tray(f'tray_place "{source}" "{self.system_apps}"')
        self.assertNotEqual(code, 0)
        self.assertEqual(out.count("was not installed by this installer"), 1)
        self.assertIn("Remove that app by hand", out)
        binary = self.installed() / "Contents" / "MacOS" / "ctx-guard-desktop"
        self.assertEqual(binary.read_bytes(), binary_bytes)
        self.assertFalse((self.state / ".stale").exists())
        self.assertNotIn("pkill", self.run_log())

    def test_an_app_with_another_bundle_id_is_left_alone(self):
        make_app(self.system_apps, bundle_id="com.example.other", payload=b"someone else's build")
        self.assert_left_alone(b"someone else's build")
        self.assertFalse(self.manifest.exists())

    def test_an_app_edited_after_install_is_left_alone(self):
        installed = self.install_ours()
        binary = installed / "Contents" / "MacOS" / "ctx-guard-desktop"
        binary.write_bytes(b"edited by hand")
        self.assert_left_alone(b"edited by hand")

    def test_a_refused_install_starts_the_existing_agent_again(self):
        make_app(self.system_apps, bundle_id="com.example.other")
        self.plist.parent.mkdir(parents=True)
        self.plist.write_text("<plist/>")
        source = make_app(self.home / "fresh")
        code, out = self.run_tray(
            "stop_old_dashboard_server() { :; }", f'tray_install_from "{source}"'
        )
        self.assertEqual(code, 0, out)
        log = self.run_log()
        self.assertLess(log.index("launchctl bootout"), log.index("launchctl bootstrap"))
        self.assertNotIn("Installed", out)

    def test_an_unrecorded_app_outside_this_home_is_left_alone_and_not_stopped(self):
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, outside, True)
        make_app(outside, payload=b"another user's build")
        self.plist.parent.mkdir(parents=True)
        self.plist.write_text("<plist/>")
        source = make_app(self.home / "fresh")
        code, out = self.run_tray(
            "stop_old_dashboard_server() { :; }",
            f'TRAY_SYSTEM_APPS="{outside}"',
            f'tray_install_from "{source}"',
        )
        self.assertEqual(code, 0, out)
        self.assertIn("Remove that app by hand", out)
        binary = outside / "CtxGuard.app" / "Contents" / "MacOS" / "ctx-guard-desktop"
        self.assertEqual(binary.read_bytes(), b"another user's build")
        log = self.run_log()
        self.assertNotIn("pkill", log)
        self.assertLess(log.index("launchctl bootout"), log.index("launchctl bootstrap"))

    def test_an_unrecorded_app_in_the_user_folder_is_stopped_then_replaced(self):
        make_app(self.user_apps, payload=b"#!/bin/sh\necho old\n")
        source = make_app(self.home / "fresh", payload=b"#!/bin/sh\necho new\n")
        code, out = self.run_tray(f'tray_place "{source}" "{self.user_apps}"')
        self.assertEqual(code, 0, out)
        self.assertIn("pkill -f", self.run_log())
        binary = self.user_apps / "CtxGuard.app" / "Contents" / "MacOS" / "ctx-guard-desktop"
        self.assertIn("echo new", binary.read_text())

    def test_an_older_install_without_a_manifest_is_replaced(self):
        make_app(self.system_apps, payload=b"#!/bin/sh\necho old\n")
        source = make_app(self.build, payload=b"#!/bin/sh\necho new\n")
        code, out = self.run_tray(f'tray_place "{source}" "{self.system_apps}"')
        self.assertEqual(code, 0, out)
        binary = self.installed() / "Contents" / "MacOS" / "ctx-guard-desktop"
        self.assertIn("echo new", binary.read_text())
        self.assertTrue(self.manifest.exists())

    def run_log(self):
        return self.calls.read_text() if self.calls.exists() else ""

    def test_delete_refuses_a_path_that_is_not_the_app(self):
        target = self.home / "precious"
        target.mkdir()
        code, _ = self.run_tray(f'tray_delete_app "{target}"')
        self.assertNotEqual(code, 0)
        self.assertTrue(target.exists())


class TestSafePlacing(TrayHome):
    def test_a_failed_copy_leaves_the_existing_app_in_place(self):
        foreign = make_app(self.system_apps, payload=b"someone else's build")
        source = make_app(self.build)
        code, _ = self.run_tray(
            f'tray_place "{source}" "{self.system_apps}"', ditto="ditto() { return 1; }"
        )
        self.assertNotEqual(code, 0)
        binary = foreign / "Contents" / "MacOS" / "ctx-guard-desktop"
        self.assertEqual(binary.read_bytes(), b"someone else's build")
        self.assertEqual(sorted(p.name for p in self.system_apps.iterdir()), ["CtxGuard.app"])

    def test_start_launches_once_and_waits_for_the_old_service(self):
        self.run_tray(f'tray_render_plist "{self.installed()}"', f'tray_start "{self.installed()}"')
        calls = self.calls.read_text()
        self.assertEqual(calls.count("launchctl bootstrap"), 1)
        self.assertLess(calls.index("launchctl print"), calls.index("launchctl bootstrap"))


class TestInstallDir(TrayHome):
    def test_a_writable_system_folder_is_used_first(self):
        code, out = self.run_tray("tray_pick_install_dir")
        self.assertEqual((code, out.strip()), (0, str(self.system_apps)))

    @unittest.skipIf(hasattr(os, "geteuid") and os.geteuid() == 0, "root can write anywhere")
    def test_a_read_only_system_folder_falls_back_to_the_user_folder(self):
        self.system_apps.chmod(0o555)
        self.addCleanup(self.system_apps.chmod, 0o755)
        code, out = self.run_tray("tray_pick_install_dir")
        self.assertEqual((code, out.strip()), (0, str(self.user_apps)))

    @unittest.skipIf(hasattr(os, "geteuid") and os.geteuid() == 0, "root can write anywhere")
    def test_a_recorded_folder_that_is_no_longer_writable_is_not_reused(self):
        self.install_ours()
        self.system_apps.chmod(0o555)
        self.addCleanup(self.system_apps.chmod, 0o755)
        code, out = self.run_tray("tray_pick_install_dir")
        self.assertEqual((code, out.strip()), (0, str(self.user_apps)))

    def test_an_upgrade_stays_where_the_app_was_installed(self):
        self.user_apps.mkdir()
        source = make_app(self.build)
        self.run_tray(f'tray_place "{source}" "{self.user_apps}"')
        code, out = self.run_tray("tray_pick_install_dir")
        self.assertEqual((code, out.strip()), (0, str(self.user_apps)))


class TestLaunchAgent(TrayHome):
    def test_the_plist_points_at_the_installed_app_and_the_user_log(self):
        app = self.user_apps / "CtxGuard.app"
        code, out = self.run_tray(f'tray_render_plist "{app}"')
        self.assertEqual(code, 0, out)
        text = self.plist.read_text()
        self.assertIn(f"<string>{app}/Contents/MacOS/ctx-guard-desktop</string>", text)
        self.assertIn(str(self.home / "Library" / "Logs" / "ctx-guard-tray.log"), text)
        self.assertNotIn("/tmp/", text.replace(str(self.home), ""))

    def test_paths_with_sed_and_xml_characters_are_written_literally(self):
        app = self.home / "A&B #1 <x>" / "CtxGuard.app"
        code, out = self.run_tray(f"tray_render_plist '{app}'")
        self.assertEqual(code, 0, out)
        text = self.plist.read_text()
        escaped = str(app).replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
        self.assertIn(f"<string>{escaped}/Contents/MacOS/ctx-guard-desktop</string>", text)

    def test_a_plist_with_another_label_is_left_alone(self):
        self.plist.parent.mkdir(parents=True)
        self.plist.write_text("<plist><string>com.example.other</string></plist>")
        code, _ = self.run_tray(f'tray_render_plist "{self.installed()}"')
        self.assertNotEqual(code, 0)
        self.assertIn("com.example.other", self.plist.read_text())

    def test_start_boots_out_the_label_not_the_file_name(self):
        self.run_tray(f'tray_render_plist "{self.installed()}"', f'tray_start "{self.installed()}"')
        calls = self.calls.read_text()
        self.assertRegex(calls, rf"launchctl bootout gui/\d+/{re.escape(LABEL)}\n")
        self.assertIn("launchctl bootstrap gui/", calls)


class TestUninstall(TrayHome):
    def test_uninstall_removes_our_app_plist_and_manifest(self):
        app = self.install_ours()
        self.run_tray(f'tray_render_plist "{app}"')
        code, out = self.run_tray("remove_tray_app")
        self.assertEqual(code, 0, out)
        self.assertFalse(app.exists())
        self.assertFalse(self.plist.exists())
        self.assertFalse(self.manifest.exists())

    def test_uninstall_keeps_an_app_edited_after_install(self):
        app = self.install_ours()
        (app / "Contents" / "MacOS" / "ctx-guard-desktop").write_text("changed")
        code, out = self.run_tray("remove_tray_app")
        self.assertEqual(code, 0, out)
        self.assertTrue(app.exists())
        self.assertIn("changed since it was installed", out)

    def test_uninstall_keeps_an_app_it_never_installed(self):
        app = make_app(self.system_apps)
        code, out = self.run_tray("remove_tray_app")
        self.assertEqual(code, 0, out)
        self.assertTrue(app.exists())
        self.assertIn("was not installed by this installer", out)

    def test_uninstall_runs_before_the_state_folder_is_moved(self):
        body = re.search(r"^do_uninstall\(\) \{.*?^\}$", INSTALL, re.S | re.M).group(0)
        self.assertLess(body.index("remove_tray_app"), body.index("retire_state_dir"))


class TestObtain(TrayHome):
    def test_without_a_release_tag_or_cargo_tauri_the_install_is_skipped_with_a_hint(self):
        fake_bin = self.home / "fakebin"
        fake_bin.mkdir()
        for tool in ("git", "cargo"):
            stub = fake_bin / tool
            stub.write_text("#!/bin/sh\nexit 1\n")
            stub.chmod(0o755)
        env = {"PATH": f"{fake_bin}:/usr/bin:/bin"}
        code, out = self.run_tray("install_tray_app", extra_env=env)
        self.assertEqual(code, 0, out)
        self.assertIn("cargo install tauri-cli", out)
        self.assertFalse(self.installed().exists())

    def test_prebuilt_only_mode_never_builds(self):
        code, _ = self.run_tray("tray_build_allowed", extra_env={"CTX_GUARD_BUILD": "prebuilt"})
        self.assertNotEqual(code, 0)

    def test_no_tray_skips_everything(self):
        code, out = self.run_tray("WITH_TRAY=false", "install_tray_app")
        self.assertEqual(code, 0, out)
        self.assertIn("--no-tray", out)


@unittest.skipUnless(sys.platform == "darwin", "needs ditto, PlistBuddy and codesign")
class TestUnpack(TrayHome):
    def zip_of(self, *apps):
        staging = self.home / "staging"
        staging.mkdir()
        for app in apps:
            shutil.copytree(app, staging / app.name)
        archive = self.home / "tray.zip"
        subprocess.run(["ditto", "-c", "-k", str(staging), str(archive)], check=True)
        return archive

    def signed_app(self, parent, bundle_id=BUNDLE_ID):
        app = make_app(parent, bundle_id=bundle_id)
        shutil.copy("/usr/bin/true", app / "Contents" / "MacOS" / "ctx-guard-desktop")
        subprocess.run(
            ["codesign", "--force", "--deep", "--sign", "-", str(app)],
            check=True,
            capture_output=True,
        )
        return app

    def unpack(self, archive):
        return self.run_tray(f'tray_unpack "{archive}" "{self.home / "out"}"', ditto="")

    def test_a_signed_app_with_our_bundle_id_is_accepted(self):
        code, out = self.unpack(self.zip_of(self.signed_app(self.build)))
        self.assertEqual(code, 0, out)

    def test_another_bundle_id_is_rejected(self):
        code, out = self.unpack(self.zip_of(self.signed_app(self.build, "com.example.other")))
        self.assertNotEqual(code, 0)
        self.assertIn("rejected", out)

    def test_an_unsigned_app_is_rejected(self):
        code, out = self.unpack(self.zip_of(make_app(self.build)))
        self.assertNotEqual(code, 0)
        self.assertIn("rejected", out)


class TestHandOver(unittest.TestCase):
    def setUp(self):
        self.work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.work, True)
        self.clone = self.work / "clone"
        self.clone.mkdir()
        (self.clone / "install.sh").write_text(
            'echo "reexec=$CTX_GUARD_REEXEC clone=$CTX_GUARD_CLONE_DIR args=$*"\n'
        )

    def run_main(self, args, env=None):
        script = "\n".join(
            [
                "set -euo pipefail",
                'info() { :; }\nok() { :; }\nwarn() { echo "WARN $*"; }',
                f'CLONE_DIR="{self.clone}"',
                'CLONE_ROOT=""',
                "CLONE_FETCHED=false",
                shell_functions(
                    "clone_present",
                    "clone_repo",
                    "fetch_uninstall_clone",
                    "reexec_wanted",
                    "script_is_piped",
                    "tty_readable",
                    "run_cloned_installer",
                    "hand_over_to_release",
                ),
                f"UNINSTALL={'true' if '--uninstall' in args else 'false'}",
                f"hand_over_to_release {' '.join(args)}",
                "echo stayed-in-piped-copy",
            ]
        )
        base = {k: v for k, v in os.environ.items() if k != "CTX_GUARD_REEXEC"}
        full_env = {**base, "CTX_GUARD_CLONE_DIR": str(self.clone), **(env or {})}
        result = subprocess.run(
            ["bash", "-c", script],
            capture_output=True,
            text=True,
            env=full_env,
            stdin=subprocess.DEVNULL,
        )
        return result.returncode, result.stdout + result.stderr

    def test_the_cloned_release_installer_runs_with_the_same_arguments(self):
        code, out = self.run_main(["--non-interactive", "--no-path"])
        self.assertEqual(code, 0, out)
        self.assertIn(f"reexec=1 clone={self.clone} args=--non-interactive --no-path", out)
        self.assertNotIn("stayed-in-piped-copy", out)

    def test_the_cloned_installer_does_not_hand_over_again(self):
        code, out = self.run_main(["--non-interactive"], env={"CTX_GUARD_REEXEC": "1"})
        self.assertEqual(code, 0, out)
        self.assertIn("stayed-in-piped-copy", out)

    def test_uninstall_also_runs_the_cloned_release_installer(self):
        code, out = self.run_main(["--uninstall"])
        self.assertEqual(code, 0, out)
        self.assertIn("args=--uninstall", out)

    def test_a_script_run_from_a_file_keeps_its_stdin(self):
        script = shell_functions("script_is_piped") + "\nscript_is_piped"
        target = self.work / "probe.sh"
        target.write_text(script)
        result = subprocess.run(["bash", str(target)], input="", text=True)
        self.assertNotEqual(result.returncode, 0)

    def test_a_clone_dir_given_by_the_user_is_never_deleted(self):
        keep = self.work / "src" / "claude-ctx-guard"
        keep.mkdir(parents=True)
        script = "\n".join(
            [
                "set -euo pipefail",
                f'CTX_GUARD_CLONE_DIR="{keep}"',
                INSTALL[INSTALL.index('if [ -n "${CTX_GUARD_CLONE_DIR:-}" ]; then') :].split(
                    "\nfi\n"
                )[0]
                + "\nfi",
                shell_functions("remove_clone_root"),
                "remove_clone_root",
            ]
        )
        env = {k: v for k, v in os.environ.items() if not k.startswith("CTX_GUARD_CLONE")}
        result = subprocess.run(["bash", "-c", script], env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(keep.exists())

    def test_main_hands_over_before_anything_else(self):
        body = re.search(r"^main\(\) \{.*?^\}$", INSTALL, re.S | re.M).group(0)
        lines = [line.strip() for line in body.splitlines()[1:3]]
        self.assertEqual(lines, ['parse_args "$@"', 'hand_over_to_release "$@"'])


class TestDesktopSources(unittest.TestCase):
    def test_background_tasks_use_the_tauri_runtime(self):
        for source in sorted((ROOT / "desktop" / "src-tauri" / "src").glob("*.rs")):
            self.assertNotIn("tokio::spawn(", source.read_text(), source.name)


class TestReleaseWorkflow(unittest.TestCase):
    text = (ROOT / ".github" / "workflows" / "auto-release.yml").read_text()

    def test_no_job_asks_for_the_retired_macos_14_runner(self):
        self.assertNotIn("macos-14", self.text)

    def test_the_tray_app_is_an_expected_release_asset(self):
        self.assertIn('"tray"', self.text)
        self.assertIn("ctx-guard-tray-macos.zip", self.text)
        self.assertIn("scripts/package-tray.sh", self.text)

    def test_publish_turns_red_when_an_asset_is_missing(self):
        publish = self.text[self.text.index("  publish:") :]
        self.assertIn("Fail when a prebuilt asset is missing", publish)
        self.assertIn("exit 1", publish)
        for asset in (
            "macos.tar.gz",
            "linux-x86_64.tar.gz",
            "linux-aarch64.tar.gz",
            "ctx-guard-tray-macos.zip",
        ):
            self.assertIn(asset, publish)


if __name__ == "__main__":
    unittest.main()
