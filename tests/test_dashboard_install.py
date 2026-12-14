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
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def shell_functions(script, *names):
    text = (ROOT / script).read_text()
    pattern = r"^ *{}\(\) \{{.*?^ *\}}$"
    return "\n".join(re.search(pattern.format(n), text, re.S | re.M).group(0) for n in names)


def shell_array(script, name):
    match = re.search(rf"^{name}=\((.*?)\)$", (ROOT / script).read_text(), re.M)
    return match.group(1).split()


def formula_dashboard_files():
    match = re.search(
        r"%w\[([^\]]*)\]\.each do \|file\|", (ROOT / "Formula/claude-ctx-guard.rb").read_text()
    )
    return match.group(1).split()


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def fetch(port, path):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}", headers={"Host": f"127.0.0.1:{port}"}
    )
    with urllib.request.urlopen(request, timeout=5) as response:
        return response.status, response.read()


INSTALL_PREAMBLE = 'info() { :; }\nok() { :; }\nwarn() { echo "WARN $*"; }\n'


class InstalledHome(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home, True)
        self.scripts = self.home / ".claude" / "scripts"
        self.dashboard = self.scripts / "dashboard"
        self.bin = self.scripts / "bin"

    def run_install_function(self, *calls):
        functions = shell_functions(
            "install.sh",
            "dashboard_file_is_ours",
            "install_dashboard_files",
            "remove_dashboard_files",
        )
        files = " ".join(shell_array("install.sh", "DASHBOARD_FILES"))
        script = "\n".join(
            [
                INSTALL_PREAMBLE,
                f'DASHBOARD_DIR="{self.dashboard}"',
                f'CLONE_DIR="{ROOT}"',
                f"DASHBOARD_FILES=({files})",
                functions,
                *calls,
            ]
        )
        return subprocess.run(["bash", "-c", script], capture_output=True, text=True, check=True)

    def install_hooks_module(self):
        hooks = self.scripts / "hooks"
        hooks.mkdir(parents=True, exist_ok=True)
        shutil.copy(ROOT / "hooks" / "ctx_guard_config.py", hooks)

    def install_ctx_guard(self):
        self.bin.mkdir(parents=True, exist_ok=True)
        shutil.copy(ROOT / "bin" / "ctx-guard", self.bin)


class TestDashboardFileLists(unittest.TestCase):
    def test_install_update_and_formula_ship_the_same_files(self):
        install = shell_array("install.sh", "DASHBOARD_FILES")
        assert shell_array("update.sh", "DASHBOARD_FILES") == install
        assert formula_dashboard_files() == install

    def test_every_listed_file_exists_in_the_repo(self):
        for name in shell_array("install.sh", "DASHBOARD_FILES"):
            assert (ROOT / "dashboard" / name).is_file(), name

    def test_every_file_the_page_loads_is_listed(self):
        listed = set(shell_array("install.sh", "DASHBOARD_FILES"))
        assert {"server.py", "index.html", "dist/main.js"} <= listed


class TestInstallDashboardFiles(InstalledHome):
    def test_install_copies_every_dashboard_file(self):
        self.run_install_function("install_dashboard_files")
        for name in shell_array("install.sh", "DASHBOARD_FILES"):
            assert (self.dashboard / name).read_bytes() == (
                ROOT / "dashboard" / name
            ).read_bytes(), name

    def test_install_leaves_a_foreign_file_alone(self):
        self.dashboard.mkdir(parents=True)
        (self.dashboard / "index.html").write_text("mine")
        result = self.run_install_function("install_dashboard_files")
        assert (self.dashboard / "index.html").read_text() == "mine"
        assert "not ours" in result.stdout

    def test_remove_deletes_ours_and_keeps_foreign_files(self):
        self.run_install_function("install_dashboard_files")
        (self.dashboard / "notes.txt").write_text("mine")
        self.run_install_function("remove_dashboard_files")
        assert sorted(p.name for p in self.dashboard.iterdir()) == ["notes.txt"]

    def test_remove_leaves_no_empty_folder(self):
        self.run_install_function("install_dashboard_files", "remove_dashboard_files")
        assert not self.dashboard.exists()


class TestUpdateSyncsDashboard(InstalledHome):
    def run_update_sync(self):
        functions = shell_functions("update.sh", "sync_file", "sync_dashboard_file")
        script = "\n".join(
            [
                INSTALL_PREAMBLE,
                "OUTDATED=0; UPDATED=0; CHECK_ONLY=false; DRY_RUN=false",
                f'DASHBOARD_DIR="{self.dashboard}"',
                f'CLONE_DIR="{ROOT}"',
                functions,
                *(
                    f"sync_dashboard_file {name}"
                    for name in shell_array("update.sh", "DASHBOARD_FILES")
                ),
            ]
        )
        return subprocess.run(["bash", "-c", script], capture_output=True, text=True, check=True)

    def test_update_installs_missing_dashboard_files(self):
        self.run_update_sync()
        for name in shell_array("update.sh", "DASHBOARD_FILES"):
            assert (self.dashboard / name).is_file(), name

    def test_update_keeps_a_foreign_file(self):
        self.dashboard.mkdir(parents=True)
        (self.dashboard / "server.py").write_text("print('mine')\n")
        self.run_update_sync()
        assert (self.dashboard / "server.py").read_text() == "print('mine')\n"


class TestPathHint(unittest.TestCase):
    def hint(self, path):
        functions = shell_functions("install.sh", "bin_dir_on_path", "print_path_hint")
        script = f'BIN_DIR="/h/.claude/scripts/bin"\nPATH="{path}"\n{functions}\nprint_path_hint'
        return subprocess.run(
            ["/bin/bash", "-c", script], capture_output=True, text=True, check=True
        ).stdout

    def test_hint_shows_the_export_line_when_bin_dir_is_missing_from_path(self):
        out = self.hint("/usr/bin:/bin")
        assert 'export PATH="$HOME/.claude/scripts/bin:$PATH"' in out

    def test_no_hint_when_bin_dir_is_on_path(self):
        assert self.hint("/usr/bin:/h/.claude/scripts/bin:/bin") == ""


class TestCtxGuardDashboardFromInstall(InstalledHome):
    def start_ctx_guard_dashboard(self, port):
        env = {
            **os.environ,
            "HOME": str(self.home),
            "BROWSER": "/usr/bin/true",
            "PATH": "/usr/bin:/bin",
        }
        proc = subprocess.Popen(
            [sys.executable, str(self.bin / "ctx-guard"), "dashboard", "--port", str(port)],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        self.addCleanup(self.stop, proc)
        return proc

    def stop(self, proc):
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait(timeout=5)
        proc.stderr.close()

    def wait_until_serving(self, port, proc):
        for _ in range(100):
            if proc.poll() is not None:
                self.fail(f"ctx-guard dashboard exited: {proc.stderr.read()!r}")
            try:
                socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
                return
            except OSError:
                time.sleep(0.1)
        self.fail("dashboard never started")

    def test_installed_ctx_guard_serves_the_page_and_its_script(self):
        self.run_install_function("install_dashboard_files")
        self.install_hooks_module()
        self.install_ctx_guard()
        port = free_port()
        proc = self.start_ctx_guard_dashboard(port)
        self.wait_until_serving(port, proc)
        status, page = fetch(port, "/")
        assert status == 200 and b"<html" in page.lower()
        status, script = fetch(port, "/dist/main.js")
        assert status == 200 and len(script) > 0

    def test_ctx_guard_without_dashboard_files_says_so(self):
        self.install_ctx_guard()
        env = {**os.environ, "HOME": str(self.home), "PATH": "/usr/bin:/bin"}
        result = subprocess.run(
            [sys.executable, str(self.bin / "ctx-guard"), "dashboard", "--port", str(free_port())],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert result.returncode != 0
        assert "server.py not found" in result.stderr


class TestDashboardPython(InstalledHome):
    def load_ctx_guard(self):
        import importlib.machinery
        import importlib.util

        loader = importlib.machinery.SourceFileLoader(
            "ctx_guard_cli", str(ROOT / "bin" / "ctx-guard")
        )
        spec = importlib.util.spec_from_loader("ctx_guard_cli", loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        return module

    def record(self, text):
        state = self.home / ".claude" / "context-guard"
        state.mkdir(parents=True, exist_ok=True)
        (state / "python").write_text(text)
        module = self.load_ctx_guard()
        module.RECORDED_PYTHON = str(state / "python")
        return module

    def test_uses_the_recorded_python(self):
        module = self.record(sys.executable + "\n")
        assert module.dashboard_python() == sys.executable

    def test_falls_back_when_the_recorded_python_is_gone(self):
        module = self.record("/nonexistent/python3\n")
        assert module.dashboard_python() == sys.executable

    def test_falls_back_when_nothing_is_recorded(self):
        module = self.load_ctx_guard()
        module.RECORDED_PYTHON = str(self.home / "missing")
        assert module.dashboard_python() == sys.executable


if __name__ == "__main__":
    unittest.main()
