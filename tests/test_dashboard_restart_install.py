"""install.sh and update.sh restart the dashboard server so a reinstall serves the new code."""

import contextlib
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from test_dashboard_install import shell_functions

ROOT = Path(__file__).resolve().parent.parent
HELPERS = ROOT / "scripts" / "dashboard-restart.sh"
INSTALL = (ROOT / "install.sh").read_text()
LISTENER = (
    "import socket, sys, time\n"
    "server = socket.socket()\n"
    "server.bind(('127.0.0.1', int(sys.argv[sys.argv.index('--port') + 1])))\n"
    "server.listen()\n"
    "time.sleep(120)\n"
)


STARTED_LISTENER = (
    "import os, socket, sys, time\n"
    "server = socket.socket()\n"
    "server.bind(('127.0.0.1', int(sys.argv[sys.argv.index('--port') + 1])))\n"
    "server.listen()\n"
    "open(os.environ['HOME'] + '/started.pid', 'w').write(str(os.getpid()))\n"
    "time.sleep(120)\n"
)
SLOW_TO_EXIT_LISTENER = (
    "import signal, socket, sys, time\n"
    "server = socket.socket()\n"
    "server.bind(('127.0.0.1', int(sys.argv[sys.argv.index('--port') + 1])))\n"
    "server.listen()\n"
    "def slow_exit(*_):\n"
    "    time.sleep(1.5)\n"
    "    sys.exit(0)\n"
    "signal.signal(signal.SIGTERM, slow_exit)\n"
    "time.sleep(120)\n"
)


INSTALLED_DASHBOARD = "home/.claude/scripts/dashboard"
OTHER_HOME_DASHBOARD = "other-home/.claude/scripts/dashboard"


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def function_body(source, name):
    start = source.index(f"{name}() {{")
    return source[start : source.index("\n}\n", start)]


class RestartHome(unittest.TestCase):
    home_name = "home"

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="ctx-guard-restart-install-"))
        self.home = self.tmp / self.home_name
        self.state = self.home / ".claude" / "context-guard"
        self.state.mkdir(parents=True)
        self.port = free_port()
        self.pids = []
        self.addCleanup(self.clean_up)
        self.cli_calls = self.tmp / "cli-calls.log"

    def clean_up(self):
        for pid in self.pids + self.recorded_started_pid():
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        for path in sorted(self.tmp.rglob("*"), reverse=True):
            path.rmdir() if path.is_dir() else path.unlink()
        self.tmp.rmdir()

    def recorded_started_pid(self):
        pid_file = self.home / "started.pid"
        text = pid_file.read_text().strip() if pid_file.exists() else ""
        return [int(text)] if text.isdigit() else []

    def start_listener(self, folder_name, script_name):
        folder = self.tmp / folder_name
        folder.mkdir(parents=True, exist_ok=True)
        script = folder / script_name
        script.write_text(LISTENER)
        launch = f'"{sys.executable}" "{script}" --port {self.port} >/dev/null 2>&1 & echo $!'
        out = subprocess.run(["sh", "-c", launch], capture_output=True, text=True, timeout=10)
        pid = int(out.stdout.strip())
        self.pids.append(pid)
        self.wait_until_listening()
        return pid

    def wait_until_listening(self):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            with socket.socket() as probe:
                if probe.connect_ex(("127.0.0.1", self.port)) == 0:
                    return
            time.sleep(0.05)
        self.fail("the test listener did not start")

    def installed(self):
        return self.home / ".claude" / "scripts"

    def install_stub_cli(self, body=None):
        cli = self.home / ".claude" / "scripts" / "bin" / "ctx-guard"
        cli.parent.mkdir(parents=True, exist_ok=True)
        body = body or f'echo "$@" >> "{self.cli_calls}"'
        cli.write_text(f"#!/bin/sh\n{body}\n")
        cli.chmod(0o755)

    def install_new_server(self):
        script = self.home / ".claude" / "scripts" / "dashboard" / "server.py"
        script.parent.mkdir(parents=True, exist_ok=True)
        script.write_text(STARTED_LISTENER)

    def started_pid(self):
        deadline = time.monotonic() + 5
        pid_file = self.home / "started.pid"
        while time.monotonic() < deadline:
            if pid_file.exists() and pid_file.read_text():
                pid = int(pid_file.read_text())
                self.pids.append(pid)
                return pid
            time.sleep(0.05)
        self.fail("the new server was not started")

    def spawn_orphan(self, command, folder):
        launch = f'( cd "{folder}" && exec {command} ) >/dev/null 2>&1 & echo $!'
        out = subprocess.run(["sh", "-c", launch], capture_output=True, text=True, timeout=10)
        pid = int(out.stdout.strip())
        self.pids.append(pid)
        self.wait_until_listening()
        return pid

    def start_relative_listener(self, folder_name):
        folder = self.tmp / folder_name
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "server.py").write_text(LISTENER)
        return self.spawn_orphan(f'"{sys.executable}" server.py --port {self.port}', folder)

    def run_shell(self, *calls):
        script = "\n".join(
            [
                "set -euo pipefail",
                f"export DASHBOARD_PORT={self.port}",
                'ok() { echo "OK $*"; }',
                'warn() { echo "WARN $*"; }',
                f'source "{HELPERS}"',
                f"DASHBOARD_PORT={self.port}",
                *calls,
            ]
        )
        env = {**os.environ, "HOME": str(self.home), "DASHBOARD_PORT": str(self.port)}
        return subprocess.run(
            ["bash", "-c", script], capture_output=True, text=True, timeout=30, env=env
        )

    def alive(self, pid):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return False
        return True

    def gone(self, pid):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if not self.alive(pid):
                return True
            time.sleep(0.05)
        return False

    def write_marker(self):
        (self.state / "dashboard-stopped").touch()


class TestStopForUpgrade(RestartHome):
    def test_our_server_on_the_port_is_stopped_and_the_tray_gets_the_job(self):
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart true")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue(self.gone(ours))
        self.assertEqual(done.stdout.count("\n"), 1)
        self.assertIn("OK dashboard server: stopped the old copy; the tray app", done.stdout)

    def test_without_a_tray_it_starts_the_new_server_itself_without_the_installed_cli(self):
        self.install_stub_cli()
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        self.install_new_server()
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart false")
        self.assertTrue(self.gone(ours))
        self.assertTrue(self.alive(self.started_pid()))
        self.assertFalse(self.cli_calls.exists())
        self.assertEqual(done.stdout.strip(), "OK dashboard server: restarted with the new files")

    def test_an_old_cli_that_runs_forever_on_dashboard_start_cannot_hang_the_step(self):
        self.install_stub_cli("sleep 300")
        self.start_listener(INSTALLED_DASHBOARD, "server.py")
        self.install_new_server()
        began = time.monotonic()
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart false")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertLess(time.monotonic() - began, 15)
        self.assertTrue(self.alive(self.started_pid()))
        self.assertIn("restarted with the new files", done.stdout)

    def test_the_new_server_starts_only_after_the_old_one_has_exited(self):
        folder = self.home / ".claude" / "scripts" / "dashboard"
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "server.py").write_text(SLOW_TO_EXIT_LISTENER)
        old = self.spawn_orphan(
            f'"{sys.executable}" "{folder / "server.py"}" --port {self.port}', folder
        )
        self.install_new_server()
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart false")
        self.assertTrue(self.gone(old))
        self.assertIn("restarted with the new files", done.stdout)
        self.assertTrue(self.alive(self.started_pid()))

    def test_without_a_tray_and_without_any_server_files_it_warns(self):
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        (self.home / ".claude" / "scripts" / "dashboard" / "server.py").unlink()
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart false")
        self.assertTrue(self.gone(ours))
        self.assertIn("WARN dashboard server: stopped the old copy", done.stdout)
        self.assertIn("ctx-guard dashboard start", done.stdout)

    def test_a_server_stopped_on_purpose_stays_stopped_and_keeps_its_marker(self):
        self.install_stub_cli()
        self.write_marker()
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart false")
        self.assertIn("left stopped", done.stdout)
        self.assertTrue((self.state / "dashboard-stopped").exists())
        self.assertFalse(self.cli_calls.exists())

    def test_a_running_server_is_left_alone_while_the_marker_exists(self):
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        self.write_marker()
        self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart true")
        self.assertTrue(self.alive(ours))

    def test_nothing_running_means_nothing_is_started_and_nothing_is_printed(self):
        self.install_stub_cli()
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart false")
        self.assertEqual(done.stdout, "")
        self.assertFalse(self.cli_calls.exists())

    def test_a_fresh_install_with_a_tray_starts_the_server_now(self):
        # Nothing was running, so the tray's wake loop would wait for a session
        # before starting the server; the popover would stay empty for minutes.
        self.install_new_server()
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart true")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue(self.alive(self.started_pid()))
        self.assertIn("restarted with the new files", done.stdout)

    def test_a_program_that_is_not_ours_on_the_port_is_never_stopped(self):
        self.install_stub_cli()
        other = self.start_listener("other", "listener.py")
        done = self.run_shell("dashboard_stop_for_upgrade", "dashboard_finish_restart false")
        self.assertTrue(self.alive(other))
        self.assertEqual(done.stdout, "")
        self.assertFalse(self.cli_calls.exists())

    def test_the_compiled_server_name_is_recognised_too(self):
        done = self.run_shell(
            f"dashboard_command_is_ours '{self.installed()}/bin/ctx-guard-dashboard --dir /d'",
            "! dashboard_command_is_ours 'nginx: master process'",
            "! dashboard_command_is_ours ''",
        )
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_only_whole_path_words_match_never_substrings(self):
        done = self.run_shell(
            "! dashboard_command_is_ours 'vim /x/notdashboard/server.py'",
            "! dashboard_command_is_ours '/bin/x-ctx-guard-dashboard-old --port 1'",
            f"dashboard_command_is_ours 'python3 {self.home}/.claude/scripts/dashboard/server.py'",
            "! dashboard_command_is_ours 'python3 /x/dashboard/server.py --port 1'",
        )
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_symlinked_path_to_our_server_counts(self):
        server_dir = Path(self.installed()) / "dashboard"
        server_dir.mkdir(parents=True, exist_ok=True)
        (server_dir / "server.py").write_text("")
        link = self.tmp / "elsewhere" / "dashboard"
        link.parent.mkdir()
        link.symlink_to(server_dir)
        done = self.run_shell(
            f"dashboard_command_is_ours 'python3 {link}/server.py --port 1'",
            f"! dashboard_command_is_ours 'python3 {self.tmp}/nolink/dashboard/server.py'",
        )
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_relative_server_py_counts_only_from_a_dashboard_folder(self):
        done = self.run_shell(
            f"dashboard_command_is_ours 'python3 server.py --port 1' {self.installed()}/dashboard",
            "! dashboard_command_is_ours 'python3 server.py --port 1' /a/dashboard",
            "! dashboard_command_is_ours 'python3 server.py --port 1' /a/other",
            "! dashboard_command_is_ours 'python3 server.py --port 1'",
        )
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_listener_started_as_relative_server_py_in_a_dashboard_folder_is_stopped(self):
        ours = self.start_relative_listener(INSTALLED_DASHBOARD)
        self.run_shell("dashboard_stop_for_upgrade")
        self.assertTrue(self.gone(ours))

    def test_a_server_of_another_home_is_left_alone(self):
        other = self.start_listener(OTHER_HOME_DASHBOARD, "server.py")
        self.run_shell("dashboard_stop_for_upgrade")
        self.assertTrue(self.alive(other))

    def test_a_relative_server_py_in_another_homes_dashboard_folder_is_left_alone(self):
        other = self.start_relative_listener(OTHER_HOME_DASHBOARD)
        self.run_shell("dashboard_stop_for_upgrade")
        self.assertTrue(self.alive(other))

    def test_another_homes_compiled_server_name_is_not_ours(self):
        done = self.run_shell(
            "! dashboard_command_is_ours '/other/.claude/scripts/bin/ctx-guard-dashboard --dir /d'",
            "! dashboard_command_is_ours 'ctx-guard-dashboard --dir /d'",
        )
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_listener_started_as_relative_server_py_elsewhere_is_left_alone(self):
        other = self.start_relative_listener("rel/other")
        self.run_shell("dashboard_stop_for_upgrade")
        self.assertTrue(self.alive(other))

    def test_a_listener_in_a_folder_that_only_ends_in_dashboard_is_left_alone(self):
        other = self.start_listener("notdashboard", "server.py")
        self.run_shell("dashboard_stop_for_upgrade")
        self.assertTrue(self.alive(other))


class TestStopForUninstall(RestartHome):
    def start_home_listener(self):
        folder = self.home / ".claude" / "scripts" / "dashboard"
        folder.mkdir(parents=True)
        script = folder / "server.py"
        script.write_text(LISTENER)
        launch = f'"{sys.executable}" "{script}" --port {self.port} >/dev/null 2>&1 & echo $!'
        out = subprocess.run(["sh", "-c", launch], capture_output=True, text=True, timeout=10)
        pid = int(out.stdout.strip())
        self.pids.append(pid)
        self.wait_until_listening()
        return pid

    def start_worker(self, root):
        hook = root / "scripts" / "hooks" / "idle-compact"
        hook.parent.mkdir(parents=True, exist_ok=True)
        hook.write_text("#!/bin/sh\nsleep 60\nexit 0\n")
        hook.chmod(0o755)
        launch = f'"{hook}" --worker s1 /t 1 tty >/dev/null 2>&1 & echo $!'
        out = subprocess.run(["sh", "-c", launch], capture_output=True, text=True, timeout=10)
        pid = int(out.stdout.strip())
        self.pids.append(pid)
        time.sleep(0.3)
        return pid

    def test_the_dashboard_server_of_this_home_is_stopped(self):
        pid = self.start_home_listener()
        self.run_shell("dashboard_stop_for_uninstall")
        self.assertTrue(self.gone(pid))

    def test_a_server_of_another_folder_is_left_alone(self):
        pid = self.start_listener("elsewhere/dashboard", "server.py")
        self.run_shell("dashboard_stop_for_uninstall")
        self.assertTrue(self.alive(pid))

    def test_the_idle_compact_worker_of_this_home_is_stopped(self):
        pid = self.start_worker(self.home / ".claude")
        self.run_shell("idle_compact_stop_workers")
        self.assertTrue(self.gone(pid))

    def test_an_idle_compact_worker_of_another_home_is_left_alone(self):
        pid = self.start_worker(self.tmp / "other-home" / ".claude")
        self.run_shell("idle_compact_stop_workers")
        self.assertTrue(self.alive(pid))

    def test_a_worker_of_a_longer_path_that_ends_in_this_home_is_left_alone(self):
        pid = self.start_worker(self.tmp / "x" / "home" / ".claude")
        shell = f'HOME="{self.tmp}/x/home"; HOME="{self.home}"; idle_compact_stop_workers'
        self.run_shell(shell)
        self.assertTrue(self.alive(pid))

    def test_a_search_that_only_mentions_the_worker_is_left_alone(self):
        folder = self.home / ".claude" / "scripts"
        folder.mkdir(parents=True)
        launch = f'sh -c "sleep 30" "idle-compact --worker " "{folder}/" >/dev/null 2>&1 & echo $!'
        out = subprocess.run(["sh", "-c", launch], capture_output=True, text=True, timeout=10)
        pid = int(out.stdout.strip())
        self.pids.append(pid)
        self.run_shell("idle_compact_stop_workers")
        self.assertTrue(self.alive(pid))

    def test_the_uninstall_runs_the_stop_before_removing_files(self):
        body = function_body(INSTALL, "do_uninstall")
        self.assertLess(body.index("stop_running_helpers"), body.index("remove_hook_scripts"))


class TestRealPython(RestartHome):
    def real_python(self, python):
        return self.run_shell(f"PYTHON='{python}' dashboard_real_python")

    def test_a_python_that_exists_is_used(self):
        result = self.real_python(sys.executable)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), sys.executable)

    def stub_environment(self, xcode_exit):
        tools = self.tmp / "tools"
        tools.mkdir()
        fake = tools / "xcode-select"
        fake.write_text(f"#!/bin/sh\necho '{tools}'\nexit {xcode_exit}\n")
        fake.chmod(0o755)
        stub = tools / "python3"
        stub.write_text("#!/bin/sh\n")
        stub.chmod(0o755)
        return tools, stub

    def run_with_stub(self, xcode_exit):
        tools, stub = self.stub_environment(xcode_exit)
        script = f'export PATH="{tools}:$PATH" CTX_GUARD_MACOS_PYTHON_STUB="{stub}"\ndashboard_real_python'
        return self.run_shell(script)

    def test_the_stub_python_is_skipped_while_xcode_select_fails(self):
        result = self.run_with_stub(1)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), "")

    def test_the_stub_python_is_used_once_the_developer_tools_exist(self):
        result = self.run_with_stub(0)
        self.assertEqual(result.returncode, 0)
        self.assertTrue(result.stdout.strip().endswith("python3"))

    def test_the_system_python_is_used_where_there_is_no_xcode_select(self):
        tools = self.tmp / "bare"
        tools.mkdir()
        python = tools / "python3"
        python.write_text("#!/bin/sh\n")
        python.chmod(0o755)
        script = f'PATH="{tools}" CTX_GUARD_MACOS_PYTHON_STUB="{python}"\ndashboard_real_python'
        result = self.run_shell(script)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), str(python))

    def test_no_python_means_no_fallback_server(self):
        result = self.real_python("no-such-python-anywhere")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), "")


class TestInstallerWiring(unittest.TestCase):
    def test_the_old_server_is_stopped_after_the_new_files_and_before_the_tray_starts(self):
        main = INSTALL[INSTALL.index("    clone_repo\n    require_hook_lists\n    detect_legacy") :]
        order = [
            main.index("install_hooks"),
            main.index("install_rust_filter"),
            main.index("install_tray_app"),
            main.index("restart_dashboard_after_install"),
        ]
        self.assertEqual(order, sorted(order))
        body = function_body(INSTALL, "tray_install_from")
        self.assertLess(body.index("tray_unload"), body.index("stop_old_dashboard_server"))
        self.assertLess(body.index("stop_old_dashboard_server"), body.index("tray_place"))
        self.assertLess(body.index("tray_place"), body.index("tray_start"))

    def test_the_server_is_only_stopped_once_per_install(self):
        body = function_body(INSTALL, "stop_old_dashboard_server")
        self.assertIn("$DASHBOARD_STOP_DONE && return 0", body)

    def test_the_tray_start_is_what_tells_the_report_the_tray_runs(self):
        self.assertIn("TRAY_STARTED=true", function_body(INSTALL, "tray_start"))
        self.assertIn('dashboard_finish_restart "$TRAY_STARTED"', INSTALL)

    def test_windows_is_no_longer_skipped(self):
        for name in ("stop_old_dashboard_server", "restart_dashboard_after_install"):
            self.assertNotIn("is_windows && return 0", function_body(INSTALL, name))


class TestHomeWithASpaceAndUnicode(RestartHome):
    home_name = "John Smith \u00fc"

    def our_dashboard(self):
        return f"{self.home_name}/.claude/scripts/dashboard"

    def test_our_server_in_such_a_home_is_stopped(self):
        ours = self.start_listener(self.our_dashboard(), "server.py")
        self.run_shell("dashboard_stop_for_upgrade")
        self.assertTrue(self.gone(ours))

    def test_a_server_of_another_home_is_still_left_alone(self):
        other = self.start_listener(OTHER_HOME_DASHBOARD, "server.py")
        self.run_shell("dashboard_stop_for_upgrade")
        self.assertTrue(self.alive(other))

    def test_a_command_line_with_the_spaced_path_is_ours_only_when_that_file_exists(self):
        server = self.home / ".claude" / "scripts" / "dashboard" / "server.py"
        server.parent.mkdir(parents=True, exist_ok=True)
        server.write_text("")
        done = self.run_shell(
            f"dashboard_command_is_ours 'python3 {server} --port 1'",
            f"! dashboard_command_is_ours 'python3 {server}.missing --port 1'",
            f"! dashboard_command_is_ours 'vim {self.tmp}/x {server.parent}/nothing/server.py'",
        )
        self.assertEqual(done.returncode, 0, done.stderr)


class TestSpacedPathCandidates(RestartHome):
    home_name = "John Smith"

    def test_a_non_default_ifs_does_not_change_how_words_are_joined(self):
        server = self.home / ".claude" / "scripts" / "dashboard" / "server.py"
        server.parent.mkdir(parents=True, exist_ok=True)
        server.write_text("")
        done = self.run_shell(
            "IFS=','",
            f"dashboard_command_is_ours 'python3 {server} --port 1'",
        )
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_long_command_line_is_cheap_and_never_ours(self):
        words = " ".join(f"/word{number}" for number in range(300))
        done = self.run_shell(f"! dashboard_command_is_ours '{words}'")
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_runs_are_capped_at_eight_words(self):
        eight = self.tmp / " ".join(f"w{n}" for n in range(1, 9))
        nine = self.tmp / " ".join(f"v{n}" for n in range(1, 10))
        eight.write_text("")
        nine.write_text("")
        done = self.run_shell(
            f"dashboard_path_candidates '{eight} {nine}' | grep -Fx -e '{eight}' -e '{nine}'"
        )
        self.assertEqual(done.stdout.splitlines(), [str(eight)])


class TestUpdateTrayPattern(RestartHome):
    def pattern_matches(self, executable):
        functions = shell_functions(
            "update.sh", "escape_ere", "tray_recorded_app", "tray_running_pattern"
        )
        script = "\n".join(
            [
                f'STATE_DIR="{self.state}"',
                functions,
                f'printf "%s" "{executable}" | grep -Eq "$(tray_running_pattern)"',
            ]
        )
        env = {**os.environ, "HOME": str(self.home)}
        done = subprocess.run(["bash", "-c", script], capture_output=True, env=env)
        return done.returncode == 0

    def test_the_system_app_counts(self):
        self.assertTrue(
            self.pattern_matches("/Applications/CtxGuard.app/Contents/MacOS/ctx-guard-desktop")
        )

    def test_the_user_app_counts(self):
        user_app = f"{self.home}/Applications/CtxGuard.app"
        self.assertTrue(self.pattern_matches(f"{user_app}/Contents/MacOS/ctx-guard-desktop"))

    def test_the_recorded_app_counts_even_with_regex_characters(self):
        app = "/opt/odd +(x) [y]/CtxGuard.app"
        (self.state / "installed-tray.sha256").write_text(f"abc  {app}\n")
        self.assertTrue(self.pattern_matches(f"{app}/Contents/MacOS/ctx-guard-desktop"))
        self.assertFalse(
            self.pattern_matches("/opt/odd  xx y/CtxGuard.app/Contents/MacOS/ctx-guard-desktop")
        )

    def test_another_homes_app_does_not_count(self):
        self.assertFalse(
            self.pattern_matches(
                "/Users/other/Applications/CtxGuard.app/Contents/MacOS/ctx-guard-desktop"
            )
        )


class TestUpdateHonoursTheMarker(RestartHome):
    def run_update(self, tray, updated="true"):
        functions = shell_functions(
            "update.sh",
            "restart_dashboard_server",
            "load_dashboard_restart",
        )
        script = "\n".join(
            [
                'ok() { echo "OK $*"; }',
                'warn() { echo "WARN $*"; }',
                "is_windows() { false; }",
                f"tray_is_running() {{ {tray}; }}",
                f'CLONE_DIR="{ROOT}"',
                f'DASHBOARD_DIR="{self.tmp / "scripts" / "dashboard"}"',
                f"DASHBOARD_SERVER_UPDATED={updated}",
                functions,
                "restart_dashboard_server",
            ]
        )
        env = {**os.environ, "HOME": str(self.home), "DASHBOARD_PORT": str(self.port)}
        return subprocess.run(
            ["bash", "-c", script], capture_output=True, text=True, timeout=30, env=env
        )

    def test_update_leaves_the_server_alone_while_the_marker_exists(self):
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        self.write_marker()
        done = self.run_update("false")
        self.assertTrue(self.alive(ours))
        self.assertIn("left stopped", done.stdout)
        self.assertTrue((self.state / "dashboard-stopped").exists())

    def test_update_without_a_tray_starts_the_server_again(self):
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        self.install_new_server()
        done = self.run_update("false")
        self.assertTrue(self.gone(ours))
        self.assertTrue(self.alive(self.started_pid()))
        self.assertIn("restarted with the new files", done.stdout)

    def test_update_returns_promptly_when_the_installed_cli_is_an_old_one_that_runs_forever(self):
        self.install_stub_cli("sleep 300")
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        self.install_new_server()
        began = time.monotonic()
        done = self.run_update("false")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertLess(time.monotonic() - began, 15)
        self.assertTrue(self.gone(ours))
        self.assertTrue(self.alive(self.started_pid()))
        self.assertIn("restarted with the new files", done.stdout)

    def test_update_with_a_tray_hands_the_start_to_the_tray(self):
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        done = self.run_update("true")
        self.assertTrue(self.gone(ours))
        self.assertIn("the tray app starts the new one", done.stdout)

    def test_update_leaves_a_program_that_is_not_ours_on_the_port(self):
        other = self.start_listener("other", "listener.py")
        done = self.run_update("false")
        self.assertTrue(self.alive(other))
        self.assertEqual(done.stdout, "")

    def test_update_does_nothing_when_the_server_files_did_not_change(self):
        ours = self.start_listener(INSTALLED_DASHBOARD, "server.py")
        done = self.run_update("false", updated="false")
        self.assertTrue(self.alive(ours))
        self.assertEqual(done.stdout, "")


if __name__ == "__main__":
    unittest.main()
