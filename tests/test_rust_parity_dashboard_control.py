"""The Rust ctx-guard-cli must run dashboard start|stop|restart|status exactly as bin/ctx-guard.

Each side gets its own scratch HOME and a free port. The compiled dashboard is switched off so
both start server.py, and the transcripts of the same sequence of actions must match once pids,
the HOME and the port are masked.
"""

import contextlib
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

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import ROOT, binary_path, skip_on_windows, skip_without

BINARY = "ctx-guard-cli"
SCRIPT = ROOT / "bin" / "ctx-guard"
PID_TEXT = re.compile(r"pid (\d+)")
LISTENER = (
    "import socket, sys, time\n"
    "server = socket.socket()\n"
    "server.bind(('127.0.0.1', int(sys.argv[sys.argv.index('--port') + 1])))\n"
    "server.listen()\n"
    "time.sleep(120)\n"
)
SEQUENCE = (
    "status",
    "start",
    "start",
    "status",
    "restart",
    "stop",
    "stop",
    "status",
    "start",
    "stop",
)


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Side:
    """One implementation run against its own scratch HOME and port."""

    def __init__(self, kind, home_name=""):
        self.kind = kind
        self.root = Path(tempfile.mkdtemp(prefix=f"dashctl-{kind}-"))
        self.home = self.root / home_name if home_name else self.root
        self.home.mkdir(exist_ok=True)
        self.port = free_port()
        self.pids = set()
        self.children = []

    def command(self, args):
        if self.kind == "rust":
            return [str(SCRIPT), *args], str(binary_path(BINARY))
        return [sys.executable, str(SCRIPT), *args], None

    def env(self):
        env = {
            "HOME": str(self.home),
            "PATH": os.environ.get("PATH", ""),
            "CTX_GUARD_COMPILED": "off",
            "LANG": "en_US.UTF-8",
        }
        if self.kind == "rust":
            env["CTX_GUARD_CLI_PYTHON"] = sys.executable
        return env

    def run(self, args):
        argv, executable = self.command(args)
        done = subprocess.run(
            argv,
            executable=executable,
            env=self.env(),
            capture_output=True,
            encoding="utf-8",
            stdin=subprocess.DEVNULL,
            timeout=60,
        )
        self.pids.update(int(pid) for pid in PID_TEXT.findall(done.stdout))
        return done

    def mask(self, text):
        text = text.replace(os.path.realpath(self.home), "<HOME>").replace(str(self.home), "<HOME>")
        text = PID_TEXT.sub("pid <PID>", text)
        return text.replace(str(self.port), "<PORT>")

    def transcript(self, actions):
        lines = []
        for action in actions:
            done = self.run(["dashboard", action, "--port", str(self.port)])
            lines.append((action, done.returncode, self.mask(done.stdout), self.mask(done.stderr)))
        return lines

    def start_relative_listener(self, folder_name):
        folder = self.home / folder_name
        folder.mkdir(parents=True)
        (folder / "server.py").write_text(LISTENER)
        child = subprocess.Popen(
            [sys.executable, "server.py", "--port", str(self.port)], cwd=folder
        )
        self.children.append(child)
        self.wait_until_listening()

    def start_absolute_listener(self):
        folder = self.home / ".claude" / "scripts" / "dashboard"
        folder.mkdir(parents=True)
        (folder / "server.py").write_text(LISTENER)
        script = folder / "server.py"
        launch = f'"{sys.executable}" "{script}" --port {self.port} >/dev/null 2>&1 & echo $!'
        out = subprocess.run(["sh", "-c", launch], capture_output=True, text=True, timeout=10)
        self.pids.add(int(out.stdout.strip()))
        self.wait_until_listening()

    def wait_until_listening(self):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            with socket.socket() as probe:
                if probe.connect_ex(("127.0.0.1", self.port)) == 0:
                    return
            time.sleep(0.05)
        raise AssertionError("the test listener did not start")

    def marker_exists(self):
        return (self.home / ".claude" / "context-guard" / "dashboard-stopped").exists()

    def clean_up(self):
        for child in self.children:
            with contextlib.suppress(ProcessLookupError):
                child.kill()
            child.wait()
        for pid in self.pids:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGTERM)
        shutil.rmtree(self.root, ignore_errors=True)


@skip_on_windows("stop needs lsof and signals")
@skip_without(BINARY)
class TestDashboardControlParity(unittest.TestCase):
    def sides(self):
        python, rust = Side("python"), Side("rust")
        self.addCleanup(python.clean_up)
        self.addCleanup(rust.clean_up)
        return python, rust

    def test_the_whole_lifecycle_prints_the_same(self):
        python, rust = self.sides()
        self.assertEqual(rust.transcript(SEQUENCE), python.transcript(SEQUENCE))
        self.assertEqual(rust.marker_exists(), python.marker_exists())

    def test_a_foreign_listener_is_left_alone_the_same_way(self):
        python, rust = self.sides()
        seen = []
        for side in (python, rust):
            with socket.socket() as holder:
                holder.bind(("127.0.0.1", side.port))
                holder.listen()
                seen.append((side.transcript(("stop", "status", "start")), side.marker_exists()))
        self.assertEqual(seen[1], seen[0])
        self.assertFalse(seen[0][1])

    def test_a_relative_server_py_is_ours_only_from_the_install_dashboard_folder(self):
        install = ".claude/scripts/dashboard"
        for folder, stops in (
            (install, True),
            ("notdashboard", False),
            ("elsewhere/dashboard", False),
        ):
            with self.subTest(folder=folder):
                python, rust = self.sides()
                seen = []
                for side in (python, rust):
                    side.start_relative_listener(folder)
                    seen.append(
                        (side.transcript(("status", "stop", "status")), side.marker_exists())
                    )
                self.assertEqual(seen[1], seen[0])
                self.assertEqual(seen[0][1], stops)

    def test_a_home_with_a_space_and_unicode_stops_its_own_server_the_same_way(self):
        for name in ("John Smith", "J\u00fcrgen M\u00fcller \u00fc"):
            with self.subTest(name=name):
                seen = []
                for kind in ("python", "rust"):
                    side = Side(kind, name)
                    self.addCleanup(side.clean_up)
                    side.start_absolute_listener()
                    seen.append(
                        (side.transcript(("status", "stop", "status")), side.marker_exists())
                    )
                self.assertEqual(seen[1], seen[0])
                self.assertTrue(seen[0][1])
                self.assertEqual(seen[0][0][1][1], 0)

    def test_help_lists_the_actions_the_same(self):
        python, rust = self.sides()
        outputs = [side.run(["help"]) for side in (python, rust)]
        self.assertEqual(outputs[1].stdout, outputs[0].stdout)
        self.assertIn("start|stop|restart|status", outputs[0].stdout)


if __name__ == "__main__":
    unittest.main()
