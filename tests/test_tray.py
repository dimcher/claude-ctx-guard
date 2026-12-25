"""Tests for the ctx-guard tray subcommand."""

import io
import json
import os
import re
import shutil
import subprocess
import types
import unittest
import urllib.request
from pathlib import Path
from unittest.mock import MagicMock, patch

REPO_DIR = Path(__file__).resolve().parent.parent
TAURI_DIR = REPO_DIR / "desktop" / "src-tauri"


def _load_ctx_guard_cli():
    """Load bin/ctx-guard as a module via exec (no .py extension)."""
    cli_path = os.path.join(os.path.dirname(__file__), "..", "bin", "ctx-guard")
    cli_path = os.path.abspath(cli_path)
    with open(cli_path) as f:
        source = f.read()
    mod = types.ModuleType("ctx_guard_cli")
    mod.__file__ = cli_path
    # Prevent main() from running on import
    source = source.replace('if __name__ == "__main__":\n    main()', "")
    exec(compile(source, cli_path, "exec"), mod.__dict__)
    return mod


_cli = _load_ctx_guard_cli()
cmd_tray = _cli.cmd_tray
TRAY_APP_PATH = _cli.TRAY_APP_PATH


PIDS_RUNNING = "4242\r\n"
PIDS_NONE = ""


def _windows_flags():
    return patch.multiple(
        _cli.subprocess, DETACHED_PROCESS=8, CREATE_NEW_PROCESS_GROUP=512, create=True
    )


@patch.object(_cli.sys, "platform", "win32")
class TestWindowsTray(unittest.TestCase):
    """Tests for 'ctx-guard tray' on Windows."""

    def run_tray(self, args, run_results):
        out = io.StringIO()
        with patch("subprocess.run", side_effect=run_results) as mock_run:
            with patch.object(urllib.request, "urlopen", side_effect=OSError("down")):
                with patch("sys.stdout", out):
                    cmd_tray(args)
        return out.getvalue(), mock_run

    def test_status_reports_pid_and_login_entry(self):
        tasklist = MagicMock(returncode=0, stdout=PIDS_RUNNING)
        reg = MagicMock(returncode=0)
        out, mock_run = self.run_tray(["status"], [tasklist, reg])
        self.assertIn("running (PID: 4242)", out)
        self.assertIn("Start at login is registered", out)
        self.assertEqual(mock_run.call_args_list[0][0][0][0], "powershell")
        self.assertEqual(mock_run.call_args_list[1][0][0][:2], ["reg", "query"])

    def test_status_when_nothing_runs(self):
        tasklist = MagicMock(returncode=0, stdout=PIDS_NONE)
        reg = MagicMock(returncode=1)
        out, _ = self.run_tray(["status"], [tasklist, reg])
        self.assertIn("is not running", out)
        self.assertIn("Start at login is not registered", out)

    def test_stop_kills_the_installed_process_tree_by_pid(self):
        found = MagicMock(returncode=0, stdout="4242\r\n77\r\n")
        killed = MagicMock(returncode=0)
        out, mock_run = self.run_tray(["stop"], [found, killed, killed])
        commands = [call[0][0] for call in mock_run.call_args_list[1:]]
        self.assertEqual(commands[0], ["taskkill", "/PID", "4242", "/T", "/F"])
        self.assertEqual(commands[1], ["taskkill", "/PID", "77", "/T", "/F"])
        self.assertIn("stopped", out)

    def test_stop_never_kills_by_image_name(self):
        found = MagicMock(returncode=0, stdout=PIDS_NONE)
        out, mock_run = self.run_tray(["stop"], [found])
        self.assertEqual(mock_run.call_count, 1)
        self.assertIn("was not running", out)

    def test_the_search_script_compares_the_recorded_path_as_a_long_path(self):
        script = _cli._windows_pids_script("C:\\Users\\o'brien\\CtxGuard.exe")
        self.assertIn("GetLongPathName", script)
        self.assertIn("$t = Long 'C:\\Users\\o''brien\\CtxGuard.exe'", script)
        self.assertIn("Get-Process -Name CtxGuard", script)

    def test_the_recorded_path_comes_from_the_manifest(self):
        manifest = "abc123  C:/Users/u/AppData/Local/Programs/CtxGuard/CtxGuard.exe\n"
        with patch("builtins.open", unittest.mock.mock_open(read_data=manifest)):
            recorded = _cli._recorded_windows_tray_path()
        self.assertEqual(recorded, "C:\\Users\\u\\AppData\\Local\\Programs\\CtxGuard\\CtxGuard.exe")

    def test_start_launches_the_installed_program_apart(self):
        tasklist = MagicMock(returncode=0, stdout=PIDS_NONE)
        out = io.StringIO()
        with _windows_flags(), patch("os.path.isfile", return_value=True):
            with patch("subprocess.run", return_value=tasklist):
                with patch("subprocess.Popen") as popen, patch("sys.stdout", out):
                    cmd_tray(["start"])
        self.assertEqual(popen.call_count, 1)
        self.assertTrue(popen.call_args[0][0][0].endswith("CtxGuard.exe"))
        self.assertEqual(popen.call_args[1]["creationflags"], 8 | 512)
        self.assertIn("^ overflow", out.getvalue())

    def test_start_does_nothing_when_already_running(self):
        tasklist = MagicMock(returncode=0, stdout=PIDS_RUNNING)
        out = io.StringIO()
        with _windows_flags(), patch("os.path.isfile", return_value=True):
            with patch("subprocess.run", return_value=tasklist):
                with patch("subprocess.Popen") as popen, patch("sys.stdout", out):
                    cmd_tray(["start"])
        popen.assert_not_called()
        self.assertIn("already running", out.getvalue())

    def test_start_without_an_installed_program_fails(self):
        with patch("os.path.isfile", return_value=False):
            with self.assertRaises(SystemExit) as raised:
                cmd_tray(["start"])
        self.assertEqual(raised.exception.code, 1)

    def test_install_registers_login_and_starts(self):
        reg_add = MagicMock(returncode=0)
        pids = MagicMock(returncode=0, stdout=PIDS_NONE)
        out = io.StringIO()
        with _windows_flags(), patch("os.path.isfile", return_value=True):
            with patch("subprocess.run", side_effect=[reg_add, pids]) as mock_run:
                with patch("subprocess.Popen") as popen, patch("sys.stdout", out):
                    cmd_tray(["install"])
        self.assertEqual(mock_run.call_args_list[0][0][0][:2], ["reg", "add"])
        self.assertIn("CtxGuard", mock_run.call_args_list[0][0][0])
        self.assertEqual(popen.call_count, 1)
        self.assertIn("Start at login is registered", out.getvalue())

    def test_install_without_an_installed_program_fails(self):
        with patch("os.path.isfile", return_value=False):
            with self.assertRaises(SystemExit) as raised:
                cmd_tray(["install"])
        self.assertEqual(raised.exception.code, 1)

    def test_uninstall_removes_login_entry_and_stops(self):
        query = MagicMock(
            returncode=0,
            stdout='    CtxGuard    REG_SZ    "C:\\Users\\u\\CtxGuard.exe"\r\n',
        )
        deleted = MagicMock(returncode=0)
        pids = MagicMock(returncode=0, stdout=PIDS_RUNNING)
        killed = MagicMock(returncode=0)
        out = io.StringIO()
        with patch.object(_cli, "_windows_tray_path", return_value=r"C:\Users\u\CtxGuard.exe"):
            with patch("subprocess.run", side_effect=[query, deleted, pids, killed]) as mock_run:
                with patch("sys.stdout", out):
                    cmd_tray(["uninstall"])
        commands = [call[0][0] for call in mock_run.call_args_list]
        self.assertEqual(commands[0][:2], ["reg", "query"])
        self.assertEqual(
            commands[1], ["reg", "delete", _cli.WINDOWS_RUN_KEY, "/v", "CtxGuard", "/f"]
        )
        self.assertEqual(commands[3], ["taskkill", "/PID", "4242", "/T", "/F"])
        self.assertIn("stopped", out.getvalue())

    def test_uninstall_keeps_a_foreign_login_entry(self):
        query = MagicMock(
            returncode=0,
            stdout='    CtxGuard    REG_SZ    "C:\\Other\\CtxGuard.exe"\r\n',
        )
        pids = MagicMock(returncode=0, stdout=PIDS_NONE)
        with patch.object(_cli, "_windows_tray_path", return_value=r"C:\Users\u\CtxGuard.exe"):
            with patch("subprocess.run", side_effect=[query, pids]) as mock_run:
                cmd_tray(["uninstall"])
        commands = [call[0][0] for call in mock_run.call_args_list]
        self.assertNotIn(["reg", "delete", _cli.WINDOWS_RUN_KEY, "/v", "CtxGuard", "/f"], commands)

    def test_unknown_action_prints_the_windows_usage(self):
        err = io.StringIO()
        with patch("sys.stderr", err), self.assertRaises(SystemExit):
            cmd_tray(["bogus"])
        self.assertIn("Usage: ctx-guard tray [start|stop|status|install|uninstall]", err.getvalue())


@patch.object(_cli.sys, "platform", "darwin")
class TestTrayStatus(unittest.TestCase):
    """Tests for 'ctx-guard tray status'."""

    @patch.object(_cli, "recorded_tray_app", return_value=None)
    @patch("subprocess.run")
    def test_status_all_healthy(self, mock_run, _recorded):
        """All three checks pass: process running, LaunchAgent registered, dashboard up."""
        pgrep_result = MagicMock(returncode=0, stdout="12345\n")
        launchctl_result = MagicMock(returncode=0)
        mock_run.side_effect = [pgrep_result, launchctl_result]

        mock_resp = MagicMock(status=200)
        mock_resp.__enter__ = lambda s: s
        mock_resp.__exit__ = MagicMock(return_value=False)

        with patch.object(urllib.request, "urlopen", return_value=mock_resp):
            cmd_tray(["status"])

        self.assertEqual(mock_run.call_count, 2)
        self.assertEqual(mock_run.call_args_list[0][0][0], ["pgrep", "-f", own_tray_pattern()])
        self.assertIn("launchctl", mock_run.call_args_list[1][0][0])

    @patch("subprocess.run")
    def test_status_process_not_running(self, mock_run):
        """Process is not running but LaunchAgent is registered."""
        pgrep_result = MagicMock(returncode=1, stdout="")
        launchctl_result = MagicMock(returncode=0)
        mock_run.side_effect = [pgrep_result, launchctl_result]

        mock_resp = MagicMock(status=200)
        mock_resp.__enter__ = lambda s: s
        mock_resp.__exit__ = MagicMock(return_value=False)

        with patch.object(urllib.request, "urlopen", return_value=mock_resp):
            cmd_tray(["status"])

        self.assertEqual(mock_run.call_count, 2)

    @patch("subprocess.run")
    def test_status_pgrep_exception_exits(self, mock_run):
        """If pgrep itself throws an exception, status exits with code 1."""
        mock_run.side_effect = OSError("pgrep not found")

        with self.assertRaises(SystemExit) as ctx:
            cmd_tray(["status"])
        self.assertEqual(ctx.exception.code, 1)

    @patch("subprocess.run")
    def test_status_dashboard_not_responding(self, mock_run):
        """Dashboard server is down — should print warning, not crash."""
        pgrep_result = MagicMock(returncode=0, stdout="999\n")
        launchctl_result = MagicMock(returncode=0)
        mock_run.side_effect = [pgrep_result, launchctl_result]

        with patch.object(urllib.request, "urlopen", side_effect=ConnectionRefusedError):
            cmd_tray(["status"])

        self.assertEqual(mock_run.call_count, 2)


@patch.object(_cli.sys, "platform", "darwin")
class TestTrayStart(unittest.TestCase):
    """Tests for 'ctx-guard tray start'."""

    @patch("subprocess.Popen")
    @patch("subprocess.run")
    @patch("os.path.isdir", return_value=True)
    def test_start_launches_when_not_running(self, mock_isdir, mock_run, mock_popen):
        """App exists and is not running — should launch it."""
        pkill_dev = MagicMock(returncode=1)
        pgrep_result = MagicMock(returncode=1, stdout="")
        mock_run.side_effect = [pkill_dev, pgrep_result]

        cmd_tray(["start"])

        mock_popen.assert_called_once()
        self.assertEqual(mock_popen.call_args[0][0], ["open", "-a", TRAY_APP_PATH])

    @patch("subprocess.Popen")
    @patch("subprocess.run")
    @patch("os.path.isdir", return_value=True)
    def test_start_skips_when_already_running(self, mock_isdir, mock_run, mock_popen):
        """App is already running — should not launch again."""
        pkill_dev = MagicMock(returncode=1)
        pgrep_result = MagicMock(returncode=0, stdout="5555\n")
        mock_run.side_effect = [pkill_dev, pgrep_result]

        cmd_tray(["start"])

        mock_popen.assert_not_called()
        self.assertEqual(mock_run.call_count, 2)

    @patch("os.path.isdir", return_value=False)
    def test_start_exits_when_app_missing(self, mock_isdir):
        """App bundle not found — should exit with error."""
        with self.assertRaises(SystemExit) as ctx:
            cmd_tray(["start"])
        self.assertEqual(ctx.exception.code, 1)


@patch.object(_cli.sys, "platform", "darwin")
def own_tray_pattern():
    apps = [os.path.expanduser("~/Applications/CtxGuard.app"), "/Applications/CtxGuard.app"]
    joined = "|".join(_cli.escape_ere(app) for app in apps)
    return f"^({joined})/" + _cli.escape_ere("Contents/MacOS/ctx-guard-desktop")


@patch.object(_cli.sys, "platform", "darwin")
@patch.object(_cli, "recorded_tray_app", return_value=None)
class TestTrayStop(unittest.TestCase):
    """Tests for 'ctx-guard tray stop'."""

    @patch("subprocess.run")
    def test_stop_kills_running_process(self, mock_run, _recorded):
        """Process is running — pkill succeeds."""
        mock_run.return_value = MagicMock(returncode=0)

        cmd_tray(["stop"])

        mock_run.assert_called_once_with(
            ["pkill", "-f", own_tray_pattern()],
            capture_output=True,
            text=True,
            timeout=5,
        )

    @patch("subprocess.run")
    def test_stop_reports_not_running(self, mock_run, _recorded):
        """Process is not running — pkill returns nonzero."""
        mock_run.return_value = MagicMock(returncode=1)

        cmd_tray(["stop"])

        mock_run.assert_called_once()


@patch.object(_cli.sys, "platform", "darwin")
class TestTrayInstall(unittest.TestCase):
    """Tests for 'ctx-guard tray install'."""

    @patch("os.path.isdir", return_value=True)
    @patch("subprocess.run")
    @patch("subprocess.check_output", return_value="/opt/homebrew\n")
    @patch("shutil.copy2")
    @patch("os.path.isfile")
    def test_install_success(self, mock_isfile, mock_copy2, mock_check_output, mock_run, _isdir):
        """Plist found and bootstrap succeeds."""
        mock_isfile.return_value = True
        bootstrap_result = MagicMock(returncode=0, stderr="", stdout="")
        mock_run.return_value = bootstrap_result

        cmd_tray(["install"])

        mock_copy2.assert_called_once()
        mock_run.assert_called_once()
        self.assertIn("bootstrap", mock_run.call_args[0][0])

    @patch("os.path.isdir", return_value=True)
    @patch("subprocess.run")
    @patch("subprocess.check_output", return_value="/opt/homebrew\n")
    @patch("shutil.copy2")
    @patch("os.path.isfile", return_value=True)
    def test_install_bootstrap_failure_warns(
        self, mock_isfile, mock_copy2, mock_check_output, mock_run, _isdir
    ):
        """Plist copied but bootstrap fails — should warn, not claim success."""
        bootstrap_result = MagicMock(returncode=1, stderr="permission denied", stdout="")
        mock_run.return_value = bootstrap_result

        cmd_tray(["install"])

        mock_copy2.assert_called_once()

    @patch("os.path.isdir", return_value=True)
    @patch("subprocess.check_output", return_value="/opt/homebrew\n")
    @patch("os.path.isfile", return_value=False)
    def test_install_no_plist_found(self, mock_isfile, mock_check_output, _isdir):
        """No plist in any candidate location — should exit with error."""
        with self.assertRaises(SystemExit) as ctx:
            cmd_tray(["install"])
        self.assertEqual(ctx.exception.code, 1)

    @patch("shutil.copy2")
    @patch("os.path.isfile", return_value=True)
    @patch("os.path.isdir", return_value=False)
    def test_install_without_the_app_stops_before_copying_the_plist(
        self, _isdir, _isfile, mock_copy2
    ):
        with self.assertRaises(SystemExit) as ctx:
            cmd_tray(["install"])
        self.assertEqual(ctx.exception.code, 1)
        mock_copy2.assert_not_called()


@patch.object(_cli.sys, "platform", "darwin")
@patch.object(_cli, "recorded_tray_app", return_value=None)
class TestTrayUninstall(unittest.TestCase):
    """Tests for 'ctx-guard tray uninstall'."""

    @patch("subprocess.run")
    @patch("os.path.isfile", return_value=True)
    @patch("os.remove")
    def test_uninstall_removes_plist_and_stops_app(
        self, mock_remove, mock_isfile, mock_run, _recorded
    ):
        """Should bootout, remove plist, and kill the app with exact match."""
        mock_run.return_value = MagicMock(returncode=0)

        cmd_tray(["uninstall"])

        self.assertEqual(mock_run.call_count, 2)
        pkill_call = mock_run.call_args_list[1]
        self.assertEqual(pkill_call[0][0], ["pkill", "-f", own_tray_pattern()])
        mock_remove.assert_called_once()

    @patch("subprocess.run")
    @patch("os.path.isfile", return_value=False)
    def test_uninstall_no_plist_present(self, mock_isfile, mock_run, _recorded):
        """Plist not installed — should report and still try to stop app."""
        mock_run.return_value = MagicMock(returncode=1)

        cmd_tray(["uninstall"])

        self.assertEqual(mock_run.call_count, 2)


@patch.object(_cli.sys, "platform", "darwin")
class TestTrayDefaultAction(unittest.TestCase):
    """Tests for default action when no argument is given."""

    @patch("subprocess.run")
    def test_default_action_is_status(self, mock_run):
        """Running 'ctx-guard tray' with no args should show status, not start the app."""
        pgrep_result = MagicMock(returncode=1, stdout="")
        launchctl_result = MagicMock(returncode=1)
        mock_run.side_effect = [pgrep_result, launchctl_result]

        with patch.object(urllib.request, "urlopen", side_effect=ConnectionRefusedError):
            cmd_tray([])

        for c in mock_run.call_args_list:
            self.assertNotIn("open", c[0][0])


class TestTrayUnknownAction(unittest.TestCase):
    """Tests for unknown tray actions."""

    def test_unknown_action_exits_with_error(self):
        """An unrecognized action should print usage and exit 1."""
        with self.assertRaises(SystemExit) as ctx:
            cmd_tray(["bogus"])
        self.assertEqual(ctx.exception.code, 1)


class TestTrayIcons(unittest.TestCase):
    """The Windows tray icon must be the white shield, like macOS on a dark menu bar."""

    def png_pixels(self, path):
        import struct
        import zlib

        data = Path(path).read_bytes()
        self.assertTrue(data[:8] == b"\x89PNG\r\n\x1a\n")
        pos, idat = 8, b""
        while pos < len(data):
            length, ctype = struct.unpack(">I4s", data[pos : pos + 8])
            chunk = data[pos + 8 : pos + 8 + length]
            if ctype == b"IHDR":
                width, height, depth, color = struct.unpack(">IIBB", chunk[:10])
                self.assertEqual((depth, color), (8, 6))  # 8-bit RGBA
            elif ctype == b"IDAT":
                idat += chunk
            pos += 12 + length
        raw = zlib.decompress(idat)
        stride = width * 4
        rows, prev, offset = [], bytearray(stride), 0
        for _ in range(height):
            ftype, offset = raw[offset], offset + 1
            line = bytearray(raw[offset : offset + stride])
            offset += stride
            for i in range(stride):
                left = line[i - 4] if i >= 4 else 0
                up = prev[i]
                up_left = prev[i - 4] if i >= 4 else 0
                if ftype == 1:
                    line[i] = (line[i] + left) & 0xFF
                elif ftype == 2:
                    line[i] = (line[i] + up) & 0xFF
                elif ftype == 3:
                    line[i] = (line[i] + ((left + up) >> 1)) & 0xFF
                elif ftype == 4:
                    p = left + up - up_left
                    pa, pb, pc = abs(p - left), abs(p - up), abs(p - up_left)
                    pred = left if pa <= pb and pa <= pc else (up if pb <= pc else up_left)
                    line[i] = (line[i] + pred) & 0xFF
            rows.append(bytes(line))
            prev = line
        return width, height, rows

    def test_windows_icon_is_white_and_the_template_is_black(self):
        icons = TAURI_DIR / "icons"
        for name, rgb in (
            ("tray-template-white.png", (255, 255, 255)),
            ("tray-template.png", (0, 0, 0)),
        ):
            width, height, rows = self.png_pixels(icons / name)
            opaque = 0
            for row in rows:
                for i in range(0, len(row), 4):
                    if row[i + 3] > 0:
                        opaque += 1
                        self.assertEqual(tuple(row[i : i + 3]), rgb, name)
            self.assertGreater(opaque, 0, name)

    def test_the_windows_branch_loads_the_white_icon(self):
        source = (TAURI_DIR / "src" / "tray.rs").read_text()
        windows = source.index('#[cfg(not(target_os = "macos"))]')
        self.assertIn("tray-template-white.png", source[windows:])


class TestDesktopPythonChoice(unittest.TestCase):
    """The tray must start the dashboard with an interpreter new enough for it."""

    def setUp(self):
        self.source = (TAURI_DIR / "src" / "server.rs").read_text()

    def function_body(self, name):
        start = self.source.index(f"fn {name}(")
        return self.source[start : self.source.index("\n}\n", start)]

    def test_reads_the_interpreter_recorded_by_the_installer(self):
        body = self.function_body("recorded_python_in")
        assert '".claude"' in body and '"context-guard"' in body and '"python"' in body

    def test_recorded_interpreter_is_tried_before_anything_else(self):
        body = self.function_body("pick_python")
        assert body.index("recorded") < body.index("PYTHON_NAMES")

    def test_system_python_is_only_the_last_resort(self):
        body = self.function_body("pick_python")
        assert body.index("PYTHON_NAMES") < body.index("system_python()")
        assert "retain" in self.function_body("python_search_dirs")

    def test_versioned_interpreters_are_listed_newest_first(self):
        names = re.findall(
            r'"(python3(?:\.\d+)?)"', self.source[: self.source.index("type StderrTail")]
        )
        versions = [n for n in names if n != "python3"]
        assert versions == sorted(versions, reverse=True)
        assert names[-1] == "python3"


class TestDesktopStartFailureIsSurfaced(unittest.TestCase):
    def setUp(self):
        self.server_rs = (TAURI_DIR / "src" / "server.rs").read_text()
        self.main_rs = (TAURI_DIR / "src" / "main.rs").read_text()
        self.tray_rs = (TAURI_DIR / "src" / "tray.rs").read_text()

    def test_early_exit_is_reported_with_stderr(self):
        assert "server_exit_status" in self.server_rs
        assert "exited immediately" in self.server_rs
        assert "tail_text" in self.server_rs

    def test_unhealthy_server_after_retries_is_an_error_not_ok(self):
        start = self.server_rs.index("pub async fn start_dashboard_server")
        body = self.server_rs[
            start : self.server_rs.index("/// Check whether the dashboard server", start)
        ]
        assert "did not become healthy" in body
        assert "may not be ready" not in body

    def test_failure_is_shown_in_the_main_window(self):
        wake_rs = (TAURI_DIR / "src" / "wake.rs").read_text()
        assert "tray::show_startup_error" in wake_rs
        assert "pub fn show_startup_error" in self.tray_rs

    def test_menu_has_a_session_count_toggle_backed_by_a_marker_file(self):
        assert "Show session count" in self.tray_rs
        assert "tray-hide-session-count" in self.tray_rs
        assert "MENU_SHOW_COUNT =>" in self.tray_rs

    def test_restart_uses_the_same_spawn_path(self):
        assert self.server_rs.count("Command::new(&python)") == 0
        assert self.server_rs.count("spawn_server(") >= 3


class TestDesktopSecurityConfig(unittest.TestCase):
    def setUp(self):
        self.config = json.loads((TAURI_DIR / "tauri.conf.json").read_text())
        self.capabilities = json.loads((TAURI_DIR / "capabilities" / "default.json").read_text())

    def test_csp_is_set(self):
        csp = self.config["app"]["security"]["csp"]
        assert isinstance(csp, str) and csp

    def test_csp_blocks_inline_and_remote_scripts_and_plugins(self):
        csp = self.config["app"]["security"]["csp"]
        directives = {d.split()[0]: d.split()[1:] for d in csp.split(";") if d.strip()}
        assert directives["script-src"] == ["'self'"]
        assert directives["object-src"] == ["'none'"]
        assert "'unsafe-eval'" not in csp

    def test_csp_lets_windows_reach_the_dashboard_and_ipc(self):
        directives = {
            d.split()[0]: d.split()[1:]
            for d in self.config["app"]["security"]["csp"].split(";")
            if d.strip()
        }
        connect = directives["connect-src"]
        assert "http://localhost:8765" in connect
        assert "ipc:" in connect

    def test_shell_open_permission_is_not_granted(self):
        assert "shell:allow-open" not in self.capabilities["permissions"]

    def test_browser_is_opened_by_the_rust_command(self):
        main_rs = (TAURI_DIR / "src" / "main.rs").read_text()
        assert "open::that_detached" in main_rs


class TestMonitorWindowLoad(unittest.TestCase):
    def setUp(self):
        self.html = (REPO_DIR / "desktop" / "src" / "monitor.html").read_text()

    def test_each_session_card_has_its_own_compact_button(self):
        main_rs = (TAURI_DIR / "src" / "main.rs").read_text()
        assert "cmd_compact_session" in self.html
        assert "data-session=" in self.html
        assert "tray::cmd_compact_session" in main_rs

    def test_polling_stops_while_the_window_is_hidden(self):
        assert "document.hidden" in self.html
        assert "clearInterval(pollTimer)" in self.html

    def test_the_panel_is_not_click_through(self):
        tray_rs = (TAURI_DIR / "src" / "tray.rs").read_text()
        assert "set_ignore_cursor_events" not in tray_rs
        assert "cmd_set_monitor_interactive" not in self.html

    def test_only_a_released_left_click_toggles_the_panel(self):
        tray_rs = (TAURI_DIR / "src" / "tray.rs").read_text()
        assert "button_state: MouseButtonState::Up" in tray_rs
        assert "show_menu_on_left_click(false)" in tray_rs

    def test_the_panel_closes_when_it_loses_focus(self):
        tray_rs = (TAURI_DIR / "src" / "tray.rs").read_text()
        assert "WindowEvent::Focused(false)" in tray_rs
        assert "Escape" in self.html

    def test_the_panel_reads_data_through_rust_not_a_cross_origin_fetch(self):
        assert "fetch(" not in self.html
        assert "cmd_panel_data" in self.html

    def test_transparent_panel_has_the_private_api_it_needs(self):
        config = json.loads((TAURI_DIR / "tauri.conf.json").read_text())
        cargo = (TAURI_DIR / "Cargo.toml").read_text()
        assert config["app"]["macOSPrivateApi"] is True
        assert "macos-private-api" in cargo

    def test_session_names_cannot_break_out_of_attributes(self):
        assert "createTextNode" not in self.html
        assert "&quot;" in self.html


class TestPanelRestartButton(unittest.TestCase):
    def setUp(self):
        self.html = (REPO_DIR / "desktop" / "src" / "monitor.html").read_text()
        self.main_rs = (TAURI_DIR / "src" / "main.rs").read_text()
        self.tray_rs = (TAURI_DIR / "src" / "tray.rs").read_text()

    def restart_function(self):
        start = self.html.index("async function restartDashboard")
        return self.html[start : self.html.index("function wireButtons", start)]

    def action_buttons(self):
        row = self.html.split('<div class="actions">')[1].split("</div>")[0]
        return re.findall(r'<button class="btn" id="([^"]+)">([^<]+)</button>', row)

    def test_the_bottom_row_has_dashboard_health_and_restart_in_the_same_style(self):
        assert self.action_buttons() == [
            ("btn-dashboard", "Dashboard"),
            ("btn-health", "Health"),
            ("btn-restart", "Restart"),
        ]

    def test_the_button_restarts_through_a_tauri_command_not_the_server(self):
        assert "tauriInvoke('cmd_restart_dashboard')" in self.html
        assert "tray::cmd_restart_dashboard" in self.main_rs
        assert "pub async fn cmd_restart_dashboard" in self.tray_rs

    def test_the_button_shows_a_busy_state_then_goes_back(self):
        body = self.restart_function()
        assert "button.disabled = true" in body and "'Restarting…'" in body
        assert "finally" in body and "button.disabled = false" in body
        assert "button.textContent = 'Restart'" in body

    def test_a_failed_restart_shows_a_short_error(self):
        body = self.restart_function()
        assert "catch (e)" in body and "Restart failed" in body


class TestTrayMenuAndStopMarker(unittest.TestCase):
    def setUp(self):
        self.tray_rs = (TAURI_DIR / "src" / "tray.rs").read_text()
        self.server_rs = (TAURI_DIR / "src" / "server.rs").read_text()

    def function_body(self, source, name):
        start = source.index(f"fn {name}(")
        return source[start : source.index("\n}\n", start)]

    def test_the_menu_has_restart_and_stop_start_items(self):
        menu = self.function_body(self.tray_rs, "build_menu")
        assert "Restart Dashboard" in menu
        assert "toggle_label(stopped)" in menu
        assert '"Stop Dashboard"' in self.tray_rs and '"Start Dashboard"' in self.tray_rs

    def test_the_marker_has_the_same_name_as_the_cli_writes(self):
        assert 'STOP_MARKER: &str = "dashboard-stopped"' in self.server_rs
        assert _cli.STOP_MARKER == "dashboard-stopped"

    def test_the_tray_does_not_start_the_server_while_the_marker_exists(self):
        start = self.function_body(self.server_rs, "start_dashboard_server")
        assert "stopped_on_purpose()" in start and "return Ok(())" in start

    def test_the_health_monitor_does_not_restart_the_server_while_the_marker_exists(self):
        monitor = self.function_body(self.server_rs, "health_round")
        assert monitor.index("stopped_on_purpose()") < monitor.index("check_server_health")
        assert monitor.index("stopped_on_purpose()") < monitor.index("restart_server")

    def test_stop_and_restart_act_on_any_server_of_ours_on_the_port(self):
        owned = (TAURI_DIR / "src" / "owned.rs").read_text()
        every = self.function_body(self.server_rs, "stop_every_dashboard")
        assert "stop_dashboard_server()" in every and "stop_owned_listener(DASHBOARD_PORT)" in every
        assert "stop_every_dashboard()" in self.function_body(
            self.server_rs, "stop_dashboard_on_purpose"
        )
        restart = self.function_body(self.server_rs, "restart_dashboard_on_purpose")
        assert "stop_every_dashboard().await?" in restart
        assert "SIGTERM" in owned and "SIGKILL" not in owned

    def test_a_failed_stop_is_reported_not_hidden(self):
        assert "pub async fn stop_dashboard_on_purpose() -> Result<(), String>" in self.server_rs
        assert "held by another program" in (TAURI_DIR / "src" / "owned.rs").read_text()

    def test_a_restart_keeps_the_marker_until_the_new_server_starts_so_the_monitor_stays_quiet(
        self,
    ):
        restart = self.function_body(self.server_rs, "restart_dashboard_on_purpose")
        assert restart.index("set_stopped_on_purpose(true)") < restart.index("stop_every_dashboard")
        assert restart.index("stop_every_dashboard") < restart.rindex("start_dashboard_on_purpose")

    def test_the_panel_says_when_the_dashboard_was_stopped_on_purpose(self):
        panel = self.function_body(self.server_rs, "panel_data")
        assert "STOPPED_ON_PURPOSE_REASON" in panel and "stopped_on_purpose()" in panel
        html = (REPO_DIR / "desktop" / "src" / "monitor.html").read_text()
        assert "indexOf('stopped-on-purpose')" in html and "ctx-guard dashboard start" in html

    def test_the_menu_and_the_panel_share_one_restart_path(self):
        assert self.tray_rs.count("server::restart_dashboard_on_purpose()") == 1
        assert self.tray_rs.count("restart_and_refresh(") >= 3


if __name__ == "__main__":
    unittest.main()


class TestCompactSessionCommand(unittest.TestCase):
    def run_cli(self, reply, code=0):
        done = MagicMock(returncode=code, stdout=reply)
        with (
            patch.object(_cli, "compiled_idle_compact", return_value=None),
            patch.object(_cli, "installed_hook", return_value="/hooks/idle-compact"),
            patch.object(_cli, "recorded_python", return_value="/py"),
            patch.object(_cli.subprocess, "run", return_value=done) as run,
            patch("builtins.print") as printed,
            self.assertRaises(SystemExit) as stop,
        ):
            _cli.cmd_compact_session("abc")
        return run, printed, stop.exception.code

    def test_it_asks_the_hook_to_compact_that_one_session(self):
        run, printed, code = self.run_cli("Sent /compact\n")
        assert run.call_args[0][0] == ["/py", "/hooks/idle-compact", "--compact-session", "abc"]
        assert run.call_args.kwargs["stdin"] is _cli.subprocess.DEVNULL
        printed.assert_called_with("Sent /compact")
        assert code == 0

    def test_a_refusal_is_passed_on_with_a_failing_exit(self):
        _, printed, code = self.run_cli(
            "Not sent: the prompt shows text or a suggestion (turn off prompt suggestions in /config)\n",
            code=1,
        )
        printed.assert_called_with(
            "Not sent: the prompt shows text or a suggestion (turn off prompt suggestions in /config)"
        )
        assert code == 1

    def test_an_old_hook_that_says_nothing_is_reported(self):
        _, printed, code = self.run_cli("")
        assert "too old" in printed.call_args[0][0]
        assert code == 1

    def test_a_hook_that_times_out_is_not_called_too_old(self):
        timeout = _cli.subprocess.TimeoutExpired("hook", 30)
        with (
            patch.object(_cli, "compiled_idle_compact", return_value=None),
            patch.object(_cli, "installed_hook", return_value="/hooks/idle-compact"),
            patch.object(_cli.subprocess, "run", side_effect=timeout),
            patch("builtins.print") as printed,
            self.assertRaises(SystemExit),
        ):
            _cli.cmd_compact_session("abc")
        assert "did not answer" in printed.call_args[0][0]

    def test_it_is_a_separate_subcommand_so_an_old_cli_refuses_it(self):
        assert "compact-session" in _cli.SUBCOMMANDS


def fake_navigator(platform):
    """The panel reads navigator.platform; Node fills it from the host, so tests pin it."""
    value = json.dumps({"platform": platform, "userAgent": ""})
    return (
        f"Object.defineProperty(globalThis, 'navigator', {{value: {value}, configurable: true}});"
    )


@unittest.skipUnless(shutil.which("node"), "needs node to run the panel script")
class TestMonitorSessionCards(unittest.TestCase):
    """Runs the panel's own card functions on a timeline, without a window."""

    def setUp(self):
        html = (REPO_DIR / "desktop" / "src" / "monitor.html").read_text()
        script = html.split("<script>", 1)[1].split("</script>", 1)[0]
        globals_ = re.findall(r"^ (?:const|let) .*;$", script, re.M)
        functions = re.findall(r"^ function \w+\(.*?\n }$", script, re.M | re.S)
        self.code = "\n".join(globals_ + functions)

    def run_panel(self, expression, timeline, platform="MacIntel"):
        program = "\n".join(
            [
                fake_navigator(platform),
                self.code,
                f"const timeline = {json.dumps(timeline)};",
                f"console.log(JSON.stringify({expression}));",
            ]
        )
        out = subprocess.run(["node", "-e", program], capture_output=True, text=True, check=True)
        return json.loads(out.stdout)

    def timeline(self, status, tokens=179000):
        return {
            "session_status": {"aaaa1111": status},
            "session_trajectories": {"aaaa1111": [{"ts": 0, "tokens": tokens}]},
            "session_ids": {"aaaa1111": "aaaa1111-full-id"},
            "session_thresholds": {"aaaa1111": {"threshold": 60000, "ceiling": 120000}},
        }

    def card(self, status, tokens=179000, platform="MacIntel"):
        expression = "cardHtml(liveSessions(timeline)[0], timeline, {}, null, 0)"
        return self.run_panel(expression, self.timeline(status, tokens), platform)

    def test_an_idle_session_over_its_threshold_can_be_compacted_on_windows(self):
        assert "data-session=" in self.card("idle", tokens=90000, platform="Win32")

    def test_a_working_session_has_no_compact_button(self):
        card = self.card("active")
        assert "data-session=" not in card
        assert "Over ceiling · compacts when idle" in card

    def test_effective_ceiling_is_threshold_plus_20k(self):
        # The hook compacts at max(ceiling, threshold + 20000), so the popover
        # must show that, not the raw ceiling.
        timeline = self.timeline("active", tokens=125000)
        timeline["session_thresholds"]["aaaa1111"] = {"threshold": 110000, "ceiling": 120000}
        limits = self.run_panel(
            "sessionLimits(timeline, {}, 'aaaa1111')", timeline
        )
        assert limits == {"threshold": 110000, "ceiling": 130000}
        card = self.run_panel(
            "cardHtml(liveSessions(timeline)[0], timeline, {}, null, 0)", timeline
        )
        assert "ceiling 130k" in card

    def test_eta_projects_time_to_the_next_limit(self):
        # Growing 5k per 10 min from 50k toward a 60k threshold: ~20 min.
        timeline = self.timeline("active", tokens=50000)
        timeline["session_trajectories"]["aaaa1111"] = [
            {"ts": 0, "tokens": 40000},
            {"ts": 600, "tokens": 45000},
            {"ts": 1200, "tokens": 50000},
        ]
        card = self.run_panel(
            "cardHtml(liveSessions(timeline)[0], timeline, {}, null, 0)", timeline
        )
        assert "≈ 20 min to threshold" in card

    def test_eta_is_hidden_for_idle_sessions_and_flat_growth(self):
        timeline = self.timeline("idle", tokens=50000)
        timeline["session_trajectories"]["aaaa1111"] = [
            {"ts": 0, "tokens": 40000},
            {"ts": 600, "tokens": 50000},
        ]
        assert "to threshold" not in self.run_panel(
            "cardHtml(liveSessions(timeline)[0], timeline, {}, null, 0)", timeline
        )
        flat = self.timeline("active", tokens=50000)
        flat["session_trajectories"]["aaaa1111"] = [
            {"ts": 0, "tokens": 50000},
            {"ts": 600, "tokens": 50000},
        ]
        assert "to threshold" not in self.run_panel(
            "cardHtml(liveSessions(timeline)[0], timeline, {}, null, 0)", flat
        )

    def test_per_card_savings_come_from_compaction_markers(self):
        timeline = self.timeline("idle", tokens=90000)
        timeline["compaction_markers"] = [
            {
                "session_id": "aaaa1111",
                "ts": 0,
                "before": 150000,
                "after": 60000,
                "by": "ctx-guard",
            },
            {
                "session_id": "aaaa1111",
                "ts": 10,
                "before": 140000,
                "after": 50000,
                "by": "ctx-guard",
            },
        ]
        card = self.run_panel(
            "cardHtml(liveSessions(timeline)[0], timeline, {}, null, 0)", timeline
        )
        assert "saved 180k in 2 compactions" in card

    def test_today_text_includes_savings_and_recall(self):
        timeline = self.timeline("idle", tokens=90000)
        timeline["compaction_markers"] = [
            {"session_id": "aaaa1111", "ts": 0, "before": 150000, "after": 60000, "by": "ctx-guard"}
        ]
        stats = {
            "compaction": {"total_savings": 42000},
            "recall": {"injections": 12, "hit_rate": 84.0, "est_tokens_injected": 3100},
        }
        text = None
        # todayText takes (timeline, stats); pass stats via a second const.
        program = (
            fake_navigator("MacIntel")
            + "\n"
            + self.code
            + f"\nconst timeline = {json.dumps(timeline)};"
            + f"\nconst stats = {json.dumps(stats)};"
            + "\nconsole.log(JSON.stringify(todayText(timeline, stats)));"
        )
        out = subprocess.run(["node", "-e", program], capture_output=True, text=True, check=True)
        text = json.loads(out.stdout)
        assert "Saved ~42k tokens today" in text
        assert "Recall: 12 injections · 84% hit · ~3k tokens" in text

    def test_recent_hook_error_picks_the_newest_within_an_hour(self):
        stats = {
            "hooks": {
                "context-guard": {"last_error": "boom", "last_error_ts": 1000},
                "recall": {"last_error": "older", "last_error_ts": 500},
                "ctxwarn": {"last_error": "stale", "last_error_ts": 100},
            }
        }
        program = (
            fake_navigator("MacIntel")
            + "\n"
            + self.code
            + f"\nconst stats = {json.dumps(stats)};"
            + "\nconsole.log(JSON.stringify(recentHookError(stats, 2000)));"
        )
        out = subprocess.run(["node", "-e", program], capture_output=True, text=True, check=True)
        assert json.loads(out.stdout) == {"hook": "context-guard", "message": "boom", "ts": 1000}
        program = program.replace("2000", "5000")
        out = subprocess.run(["node", "-e", program], capture_output=True, text=True, check=True)
        assert json.loads(out.stdout) is None

    def test_an_idle_session_under_its_threshold_has_no_compact_button(self):
        assert "data-session=" not in self.card("idle", tokens=30000)

    def test_an_idle_session_over_its_threshold_can_be_compacted(self):
        assert "data-session=" in self.card("idle", tokens=90000)

    def test_a_compact_in_progress_keeps_its_disabled_button_while_the_session_works(self):
        expression = (
            "(compactNotes['aaaa1111'] = {busy: true, text: 'x', until: Date.now() + 60000}, "
            "cardHtml(liveSessions(timeline)[0], timeline, {}, null, 0))"
        )
        card = self.run_panel(expression, self.timeline("active"))
        assert "Compacting…" in card and " disabled" in card

    def test_a_closed_session_has_no_compact_button(self):
        card = self.card("closed")
        assert "data-session=" not in card
        assert ">closed</span>" in card
        assert "Closed" in card

    def test_an_idle_session_over_the_ceiling_does_not_claim_a_compact_is_pending(self):
        card = self.card("idle")
        assert "pending" not in card
        assert "Over ceiling · idle" in card
        assert "data-session=" in card

    def test_closed_sessions_are_not_counted_as_open(self):
        timeline = self.timeline("closed")
        timeline["session_status"]["bbbb2222"] = "active"
        timeline["session_trajectories"]["bbbb2222"] = [{"ts": 0, "tokens": 1000}]
        assert self.run_panel("openSessions(liveSessions(timeline)).length", timeline) == 1
        assert self.run_panel("liveSessions(timeline).map(s => s.sid)", timeline) == [
            "bbbb2222",
            "aaaa1111",
        ]
