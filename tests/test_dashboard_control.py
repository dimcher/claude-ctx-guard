"""Tests for ctx-guard dashboard start|stop|restart|status and the stop marker."""

import contextlib
import io
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from isolated_home import IsolatedHome
from test_tray import _load_ctx_guard_cli

REPO_DIR = Path(__file__).resolve().parent.parent
CLI = REPO_DIR / "bin" / "ctx-guard"
OURS_PYTHON = "/usr/bin/python3 /home/u/.claude/scripts/dashboard/server.py --port 8765"
OURS_COMPILED = "/home/u/.claude/scripts/bin/ctx-guard-dashboard --dir /x --port 8765"
OTHER = "nginx: master process"
INSTALL_ROOT = "/home/u/.claude/scripts"
OTHER_HOME_PYTHON = "/usr/bin/python3 /Users/real/.claude/scripts/dashboard/server.py --port 8765"
OTHER_HOME_COMPILED = "/Users/real/.claude/scripts/bin/ctx-guard-dashboard --dir /x --port 8765"
PID_TEXT = re.compile(r"pid (\d+)")

_cli = _load_ctx_guard_cli()


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


HOLDER = (
    "import socket, sys, time\n"
    "server = socket.socket()\n"
    "server.bind(('127.0.0.1', int(sys.argv[sys.argv.index('--port') + 1])))\n"
    "server.listen()\n"
    "time.sleep(60)\n"
)


def wait_until_listening(port):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        with socket.socket() as probe:
            if probe.connect_ex(("127.0.0.1", port)) == 0:
                return
        time.sleep(0.05)
    raise AssertionError("the test listener did not start")


def run_quiet(function, *args):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = function(*args)
    return code, out.getvalue(), err.getvalue()


class RootsCase(unittest.TestCase):
    def setUp(self):
        patcher = patch.object(_cli, "install_roots", return_value=[INSTALL_ROOT])
        patcher.start()
        self.addCleanup(patcher.stop)


class HomeCase(unittest.TestCase):
    def setUp(self):
        self.isolated = IsolatedHome()
        self.isolated.start()
        self.addCleanup(self.isolated.stop)
        self.marker = Path(_cli.stop_marker_path())

    def make_marker(self):
        self.marker.parent.mkdir(parents=True, exist_ok=True)
        self.marker.touch()


class TestServerKind(RootsCase):
    def test_recognises_our_compiled_and_python_servers(self):
        self.assertEqual(_cli.server_kind(OURS_COMPILED), "compiled")
        self.assertEqual(_cli.server_kind(OURS_PYTHON), "python")

    def test_a_server_of_another_home_is_not_ours(self):
        for command in (OTHER_HOME_PYTHON, OTHER_HOME_COMPILED, "ctx-guard-dashboard --port 1"):
            with self.subTest(command=command):
                self.assertIsNone(_cli.server_kind(command))
        other_dashboard = "/Users/real/.claude/scripts/dashboard"
        self.assertIsNone(_cli.server_kind("python3 server.py", other_dashboard))

    def test_anything_else_is_not_ours(self):
        for command in (OTHER, "python3 -m http.server 8765", ""):
            with self.subTest(command=command):
                self.assertIsNone(_cli.server_kind(command))


class TestServerKindMatchesWholeWords(RootsCase):
    def test_a_substring_of_a_longer_name_is_not_ours(self):
        for command in (
            "vim /x/notdashboard/server.py",
            "/bin/x-ctx-guard-dashboard-old --port 1",
            "python3 /x/dashboard/server.pyc",
        ):
            with self.subTest(command=command):
                self.assertIsNone(_cli.server_kind(command))

    def test_a_relative_server_py_is_ours_only_from_the_install_dashboard_folder(self):
        command = "python3 server.py --port 8765"
        self.assertEqual(_cli.server_kind(command, INSTALL_ROOT + "/dashboard"), "python")
        relative = "python3 ./server.py"
        self.assertEqual(_cli.server_kind(relative, INSTALL_ROOT + "/dashboard/"), "python")
        self.assertIsNone(_cli.server_kind(command, "/a/b/dashboard"))
        self.assertIsNone(_cli.server_kind(command, "/a/b/other"))
        self.assertIsNone(_cli.server_kind(command))

    def test_the_working_directory_is_only_read_for_a_relative_script(self):
        with patch.object(_cli, "process_cwd", return_value=INSTALL_ROOT + "/dashboard") as cwd:
            self.assertEqual(_cli.command_kind(5, "python3 server.py"), "python")
            self.assertIsNone(_cli.command_kind(5, "nginx: master process"))
        cwd.assert_called_once_with(5)


class TestSendTerm(HomeCase):
    @unittest.skipIf(os.name == "nt", "Windows stops with taskkill, covered below")
    def test_a_pid_that_is_already_gone_counts_as_sent(self):
        with patch.object(_cli.os, "kill", side_effect=ProcessLookupError):
            self.assertTrue(_cli.send_term(1))

    @unittest.skipIf(os.name == "nt", "Windows stops with taskkill, covered below")
    def test_a_refusal_is_reported_not_raised(self):
        with patch.object(_cli.os, "kill", side_effect=PermissionError):
            self.assertFalse(_cli.send_term(1))
            code, _, err = run_quiet_stop(("ours", 1, "python"))
        self.assertEqual(code, 1)
        self.assertIn("not allowed to stop the dashboard (pid 1)", err)


def run_quiet_stop(state):
    with patch.object(_cli, "dashboard_state", return_value=state):
        return run_quiet(_cli.stop_dashboard, 8765)


NETSTAT_TEXT = """
Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1020
  TCP    127.0.0.1:18765        0.0.0.0:0              LISTENING       7
  TCP    127.0.0.1:8765         0.0.0.0:0              LISTENING       4242
  TCP    127.0.0.1:50000        127.0.0.1:8765         ESTABLISHED     99
"""


class TestWindowsProcessLookups(unittest.TestCase):
    """On Windows the pid comes from netstat, the command line from WMI, and the stop
    from taskkill; the working directory is never read, so a bare server.py is refused."""

    def test_netstat_gives_the_pid_that_listens_on_the_port(self):
        self.assertEqual(_cli.netstat_listener(NETSTAT_TEXT, 8765), 4242)
        self.assertIsNone(_cli.netstat_listener(NETSTAT_TEXT, 9999))

    def test_listener_pid_uses_netstat_on_windows(self):
        done = subprocess.CompletedProcess(args=[], returncode=0, stdout=NETSTAT_TEXT, stderr="")
        with (
            patch.object(_cli.os, "name", "nt"),
            patch.object(_cli.subprocess, "run", return_value=done) as run,
        ):
            self.assertEqual(_cli.listener_pid(8765), 4242)
        run.assert_called_once_with(
            ["netstat", "-ano", "-p", "TCP"], capture_output=True, text=True, timeout=10
        )

    def test_process_command_uses_wmi_on_windows(self):
        done = subprocess.CompletedProcess(
            args=[], returncode=0, stdout="python server.py\r\n", stderr=""
        )
        with (
            patch.object(_cli.os, "name", "nt"),
            patch.object(_cli.subprocess, "run", return_value=done) as run,
        ):
            self.assertEqual(_cli.process_command(7), "python server.py")
        run.assert_called_once_with(
            [
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-CimInstance Win32_Process -Filter 'ProcessId=7').CommandLine",
            ],
            capture_output=True,
            text=True,
            timeout=10,
        )

    def test_process_cwd_is_never_read_on_windows(self):
        with patch.object(_cli.os, "name", "nt"), patch.object(_cli.subprocess, "run") as run:
            self.assertEqual(_cli.process_cwd(7), "")
        run.assert_not_called()

    def test_a_bare_server_py_is_refused_on_windows(self):
        # No cwd on Windows, so the relative-script rule can never confirm ownership.
        self.assertIsNone(_cli.server_kind("python3 server.py --port 8765", ""))


class TestDashboardState(RootsCase):
    def state_with(self, pid, command, answers=False):
        with (
            patch.object(_cli, "listener_pid", return_value=pid),
            patch.object(_cli, "process_command", return_value=command),
            patch.object(_cli, "ours_is_running", return_value=answers),
        ):
            return _cli.dashboard_state(8765)

    def test_free_when_nothing_listens_and_nothing_answers(self):
        self.assertEqual(self.state_with(None, ""), ("free", None, None))

    def test_ours_without_pid_when_it_answers_but_the_pid_is_unknown(self):
        self.assertEqual(self.state_with(None, "", answers=True), ("ours", None, None))

    def test_ours_when_the_listener_runs_our_server(self):
        self.assertEqual(self.state_with(42, OURS_PYTHON), ("ours", 42, "python"))
        self.assertEqual(self.state_with(42, OURS_COMPILED), ("ours", 42, "compiled"))

    def test_foreign_when_another_program_holds_the_port(self):
        self.assertEqual(self.state_with(42, OTHER, answers=True), ("foreign", 42, None))


class TestStop(HomeCase):
    def stop_with(self, state, gone=True):
        with (
            patch.object(_cli, "dashboard_state", return_value=state),
            patch.object(_cli.os, "kill") as kill,
            patch.object(_cli, "wait_until_gone", return_value=gone),
        ):
            result = run_quiet(_cli.stop_dashboard, 8765)
        return result, kill

    @unittest.skipIf(os.name == "nt", "Windows stops with taskkill, covered below")
    def test_sends_sigterm_to_our_server_and_writes_the_marker(self):
        (code, out, _), kill = self.stop_with(("ours", 4242, "python"))
        self.assertEqual(code, 0)
        kill.assert_called_once_with(4242, signal.SIGTERM)
        self.assertIn("stopped (pid 4242)", out)
        self.assertTrue(self.marker.exists())

    def test_never_touches_a_program_that_is_not_ours(self):
        (code, _, err), kill = self.stop_with(("foreign", 4242, None))
        self.assertEqual(code, 1)
        kill.assert_not_called()
        self.assertIn("held by another program (pid 4242)", err)
        self.assertFalse(self.marker.exists())

    def test_reports_failure_when_the_server_does_not_go_away(self):
        (code, _, err), _ = self.stop_with(("ours", 4242, "python"), gone=False)
        self.assertEqual(code, 1)
        self.assertIn("still running", err)

    def test_the_status_words_do_not_promise_that_an_old_tray_obeys_the_marker(self):
        self.make_marker()
        with patch.object(_cli, "dashboard_state", return_value=("free", None, None)):
            _, out, _ = run_quiet(_cli.status_dashboard, 8765)
        self.assertIn("a tray app of this version will not start it (older trays may)", out)

    def test_not_running_still_writes_the_marker(self):
        (code, out, _), kill = self.stop_with(("free", None, None))
        self.assertEqual(code, 0)
        kill.assert_not_called()
        self.assertIn("not running", out)
        self.assertTrue(self.marker.exists())

    def test_refuses_to_guess_the_process_when_the_pid_is_unknown(self):
        (code, _, err), kill = self.stop_with(("ours", None, None))
        self.assertEqual(code, 1)
        kill.assert_not_called()
        self.assertIn("cannot find the dashboard process", err)

    def test_stops_with_taskkill_on_windows(self):
        done = subprocess.CompletedProcess(args=[], returncode=0, stdout="", stderr="")
        with (
            patch.object(_cli, "dashboard_state", return_value=("ours", 4242, "python")),
            patch.object(_cli.os, "name", "nt"),
            patch.object(_cli.subprocess, "run", return_value=done) as run,
            patch.object(_cli, "wait_until_gone", return_value=True),
        ):
            code, out, _ = run_quiet(_cli.stop_dashboard, 8765)
        self.assertEqual(code, 0)
        self.assertIn("stopped (pid 4242)", out)
        run.assert_called_once_with(
            ["taskkill", "/PID", "4242", "/T", "/F"], capture_output=True, timeout=10
        )
        self.assertTrue(self.marker.exists())


class TestStartAndStatus(HomeCase):
    def with_state(self, state):
        return patch.object(_cli, "dashboard_state", return_value=state)

    def test_start_removes_the_marker_and_does_nothing_when_already_running(self):
        self.make_marker()
        with self.with_state(("ours", 7, "python")), patch.object(_cli, "spawn_detached") as spawn:
            code, out, _ = run_quiet(_cli.start_dashboard, 8765)
        self.assertEqual(code, 0)
        spawn.assert_not_called()
        self.assertIn("already running", out)
        self.assertFalse(self.marker.exists())

    def test_start_refuses_a_port_held_by_another_program(self):
        self.make_marker()
        with self.with_state(("foreign", 7, None)), patch.object(_cli, "spawn_detached") as spawn:
            code, _, err = run_quiet(_cli.start_dashboard, 8765)
        self.assertEqual(code, 1)
        spawn.assert_not_called()
        self.assertIn("another program", err)
        self.assertTrue(self.marker.exists())

    def test_status_names_the_server_and_the_pid(self):
        with self.with_state(("ours", 7, "compiled")):
            code, out, _ = run_quiet(_cli.status_dashboard, 8765)
        self.assertEqual(code, 0)
        self.assertIn("running at http://localhost:8765 (pid 7, compiled server)", out)

    def test_status_is_nonzero_when_it_is_not_running(self):
        with self.with_state(("free", None, None)):
            code, out, _ = run_quiet(_cli.status_dashboard, 8765)
        self.assertEqual(code, 1)
        self.assertIn("not running on port 8765", out)
        self.assertNotIn("Stopped on purpose", out)

    def test_status_mentions_the_stop_marker(self):
        self.make_marker()
        with self.with_state(("free", None, None)):
            _, out, _ = run_quiet(_cli.status_dashboard, 8765)
        self.assertIn("Stopped on purpose", out)

    def test_restart_stops_then_starts(self):
        calls = []

        def step(name):
            return lambda port: calls.append(name) or 0

        with patch.object(_cli, "stop_dashboard", side_effect=step("stop")):
            with patch.object(_cli, "start_dashboard", side_effect=step("start")):
                self.assertEqual(_cli.restart_dashboard(1), 0)
        self.assertEqual(calls, ["stop", "start"])

    def test_restart_does_not_start_after_a_failed_stop(self):
        with patch.object(_cli, "stop_dashboard", return_value=1):
            with patch.object(_cli, "start_dashboard") as start:
                self.assertEqual(_cli.restart_dashboard(1), 1)
        start.assert_not_called()


class TestParsePort(unittest.TestCase):
    def test_default_and_last_port_wins(self):
        self.assertEqual(_cli.parse_port([]), 8765)
        self.assertEqual(_cli.parse_port(["--port", "1", "--port", "9000"]), 9000)

    def test_bad_port_exits(self):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            _cli.parse_port(["--port", "abc"])


class TestHelp(unittest.TestCase):
    def test_help_lists_the_actions(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            _cli.cmd_help()
        self.assertIn("start|stop|restart|status", out.getvalue())


class TestServerKindInAHomeWithASpace(unittest.TestCase):
    def setUp(self):
        base = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, base, True)
        self.home = base / "John Smith \u00fc"
        self.dashboard = self.home / ".claude" / "scripts" / "dashboard"
        self.dashboard.mkdir(parents=True)
        (self.dashboard / "server.py").write_text("")
        (self.home / ".claude" / "scripts" / "bin").mkdir()
        (self.home / ".claude" / "scripts" / "bin" / "ctx-guard-dashboard").write_text("")
        self.roots = [_cli.path_word(str(self.home / ".claude" / "scripts"))]

    def test_the_python_server_is_ours(self):
        command = f"/usr/bin/python3 {self.dashboard}/server.py --port 8765"
        self.assertEqual(_cli.server_kind(command, "", self.roots), "python")

    def test_the_compiled_server_is_ours(self):
        binary = self.home / ".claude" / "scripts" / "bin" / "ctx-guard-dashboard"
        command = f"{binary} --dir {self.dashboard} --port 8765"
        self.assertEqual(_cli.server_kind(command, "", self.roots), "compiled")

    def test_a_path_that_does_not_exist_is_not_ours(self):
        command = f"python3 {self.dashboard}/gone/dashboard/server.py --port 1"
        self.assertIsNone(_cli.server_kind(command, "", self.roots))

    def test_a_long_command_line_checks_a_bounded_number_of_files(self):
        command = " ".join(f"/word{number}" for number in range(300))
        with patch.object(_cli.os.path, "isfile", return_value=False) as isfile:
            self.assertIsNone(_cli.server_kind(command, "", self.roots))
        self.assertLessEqual(isfile.call_count, 300 * 7)

    def test_a_word_that_does_not_start_like_a_path_begins_no_run(self):
        command = f"python3 x{self.dashboard}/server.py --port 1"
        with patch.object(_cli.os.path, "isfile", return_value=True) as isfile:
            self.assertIsNone(_cli.server_kind(command, "", self.roots))
        self.assertEqual(isfile.call_count, 0)

    def test_another_argument_does_not_make_a_foreign_server_ours(self):
        command = f"vim {self.home}/notes.txt /x/dashboard/server.py"
        self.assertIsNone(_cli.server_kind(command, "", self.roots))


class TestRealServerLifecycle(unittest.TestCase):
    """Starts a real server on a free port in a scratch HOME and stops only what it started."""

    def setUp(self):
        self.isolated = IsolatedHome()
        self.isolated.start()
        self.addCleanup(self.isolated.stop)
        self.port = free_port()
        self.started = set()
        self.addCleanup(self.stop_what_we_started)

    def stop_what_we_started(self):
        for pid in self.started:
            # On Windows an invalid pid raises WinError 87, not ProcessLookupError.
            with contextlib.suppress(OSError):
                os.kill(pid, signal.SIGTERM)

    def ctx(self, action):
        env = {**os.environ, "CTX_GUARD_COMPILED": "off"}
        done = subprocess.run(
            [sys.executable, str(CLI), "dashboard", action, "--port", str(self.port)],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        self.started.update(int(pid) for pid in PID_TEXT.findall(done.stdout))
        return done

    def marker(self):
        return Path(self.isolated.home) / ".claude" / "context-guard" / "dashboard-stopped"

    def test_start_status_restart_stop(self):
        self.assertEqual(self.ctx("status").returncode, 1)
        started = self.ctx("start")
        self.assertEqual(started.returncode, 0, started.stderr)
        self.assertIn(f"Dashboard started at http://localhost:{self.port}", started.stdout)
        self.assertIn("already running", self.ctx("start").stdout)
        self.assertIn("Python server.py", self.ctx("status").stdout)
        self.assertEqual(self.ctx("restart").returncode, 0)
        stopped = self.ctx("stop")
        self.assertEqual(stopped.returncode, 0, stopped.stderr)
        self.assertTrue(self.marker().exists())
        self.assertEqual(self.ctx("status").returncode, 1)
        self.assertEqual(self.ctx("start").returncode, 0)
        self.assertFalse(self.marker().exists())
        self.assertEqual(self.ctx("stop").returncode, 0)

    @unittest.skipIf(os.name == "nt", "lsof is not on Windows")
    def test_stop_leaves_a_foreign_listener_alone(self):
        with socket.socket() as holder:
            holder.bind(("127.0.0.1", self.port))
            holder.listen()
            done = self.ctx("stop")
            self.assertEqual(done.returncode, 1)
            self.assertIn("held by another program", done.stderr)
            self.assertFalse(self.marker().exists())

    @unittest.skipIf(os.name == "nt", "lsof is not on Windows")
    def test_stop_works_when_home_has_a_space_and_unicode(self):
        base = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, base, True)
        home = base / "John Smith \u00fc"
        folder = home / ".claude" / "scripts" / "dashboard"
        folder.mkdir(parents=True)
        (folder / "server.py").write_text(HOLDER)
        launch = f'"{sys.executable}" "{folder / "server.py"}" --port {self.port} >/dev/null 2>&1 & echo $!'
        out = subprocess.run(["sh", "-c", launch], capture_output=True, text=True, timeout=10)
        pid = int(out.stdout.strip())
        self.started.add(pid)
        wait_until_listening(self.port)
        env = {**os.environ, "HOME": str(home), "CTX_GUARD_COMPILED": "off"}
        done = subprocess.run(
            [sys.executable, str(CLI), "dashboard", "stop", "--port", str(self.port)],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("pid", done.stdout)

    @unittest.skipIf(os.name == "nt", "lsof is not on Windows")
    def test_stop_leaves_a_server_of_another_home_alone(self):
        other_home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, other_home, True)
        folder = other_home / ".claude" / "scripts" / "dashboard"
        folder.mkdir(parents=True)
        server = folder / "server.py"
        server.write_text(HOLDER)
        child = subprocess.Popen([sys.executable, str(server), "--port", str(self.port)])
        self.addCleanup(child.wait)
        self.addCleanup(child.kill)
        wait_until_listening(self.port)
        done = self.ctx("stop")
        self.assertEqual(done.returncode, 1)
        self.assertIn("held by another program", done.stderr)
        self.assertIsNone(child.poll())
        self.assertFalse(self.marker().exists())


if __name__ == "__main__":
    unittest.main()
