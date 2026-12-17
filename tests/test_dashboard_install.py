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
from unittest import mock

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
        self.manifest = self.home / ".claude" / "context-guard" / "installed-dashboard.sha256"
        self.clone = ROOT

    def manifest_names(self):
        if not self.manifest.exists():
            return []
        return [line.split()[1] for line in self.manifest.read_text().splitlines()]

    def fake_clone(self):
        clone = self.home / "clone"
        shutil.copytree(
            ROOT / "dashboard", clone / "dashboard", ignore=shutil.ignore_patterns("node_modules")
        )
        self.clone = clone
        return clone / "dashboard"

    def run_install_function(self, *calls):
        functions = shell_functions(
            "install.sh",
            "file_sha",
            "dashboard_manifest_sha",
            "write_dashboard_manifest_entry",
            "record_dashboard_file",
            "forget_dashboard_file",
            "dashboard_file_is_ours",
            "install_dashboard_file",
            "install_dashboard_files",
            "remove_dashboard_files",
        )
        files = " ".join(shell_array("install.sh", "DASHBOARD_FILES"))
        script = "\n".join(
            [
                "set -euo pipefail",
                INSTALL_PREAMBLE,
                f'DASHBOARD_DIR="{self.dashboard}"',
                f'DASHBOARD_MANIFEST="{self.manifest}"',
                f'CLONE_DIR="{self.clone}"',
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

    def test_install_records_a_checksum_for_every_file(self):
        self.run_install_function("install_dashboard_files")
        assert sorted(self.manifest_names()) == sorted(shell_array("install.sh", "DASHBOARD_FILES"))

    def test_remove_clears_the_checksum_list(self):
        self.run_install_function("install_dashboard_files", "remove_dashboard_files")
        assert not self.manifest.exists()

    def test_remove_keeps_a_file_edited_after_install(self):
        self.run_install_function("install_dashboard_files")
        (self.dashboard / "index.html").write_text("<!-- ctx-guard --> my edit")
        self.run_install_function("remove_dashboard_files")
        assert (self.dashboard / "index.html").read_text() == "<!-- ctx-guard --> my edit"

    def test_a_foreign_file_that_mentions_ctx_guard_is_still_foreign(self):
        self.dashboard.mkdir(parents=True)
        (self.dashboard / "server.py").write_text("# my ctx-guard notes\n")
        self.run_install_function("install_dashboard_files", "remove_dashboard_files")
        assert (self.dashboard / "server.py").read_text() == "# my ctx-guard notes\n"

    def test_install_upgrades_a_file_from_an_older_install(self):
        source = self.fake_clone()
        (source / "index.html").write_text("old page")
        self.run_install_function("install_dashboard_files")
        (source / "index.html").write_text("new page")
        self.run_install_function("install_dashboard_files")
        assert (self.dashboard / "index.html").read_text() == "new page"

    def test_a_missing_source_file_warns_and_installs_the_rest(self):
        source = self.fake_clone()
        (source / "dist" / "main.js").unlink()
        result = self.run_install_function("install_dashboard_files")
        assert "missing" in result.stdout
        assert (self.dashboard / "server.py").is_file()
        assert not (self.dashboard / "dist" / "main.js").exists()


class TestUpdateSyncsDashboard(InstalledHome):
    def run_update_sync(self):
        functions = shell_functions(
            "update.sh",
            "sync_file",
            "file_sha",
            "dashboard_manifest_sha",
            "record_dashboard_file",
            "dashboard_file_is_ours",
            "sync_dashboard_file",
        )
        script = "\n".join(
            [
                "set -euo pipefail",
                INSTALL_PREAMBLE,
                "OUTDATED=0; UPDATED=0; CHECK_ONLY=false; DRY_RUN=false",
                f'DASHBOARD_DIR="{self.dashboard}"',
                f'DASHBOARD_MANIFEST="{self.manifest}"',
                f'CLONE_DIR="{self.clone}"',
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

    def test_update_records_checksums(self):
        self.run_update_sync()
        assert sorted(self.manifest_names()) == sorted(shell_array("update.sh", "DASHBOARD_FILES"))

    def test_update_replaces_a_file_it_installed_earlier(self):
        source = self.fake_clone()
        (source / "index.html").write_text("old page")
        self.run_update_sync()
        (source / "index.html").write_text("new page")
        self.run_update_sync()
        assert (self.dashboard / "index.html").read_text() == "new page"

    def test_update_keeps_a_file_edited_after_install(self):
        source = self.fake_clone()
        self.run_update_sync()
        (self.dashboard / "index.html").write_text("my edit")
        (source / "index.html").write_text("new page")
        self.run_update_sync()
        assert (self.dashboard / "index.html").read_text() == "my edit"


class TestPathHint(unittest.TestCase):
    def hint(self, path):
        functions = shell_functions("install.sh", "bin_dir_on_path", "print_path_hint")
        script = f'BIN_DIR="/h/.claude/scripts/bin"\nPATH_RC=""\nPATH="{path}"\n{functions}\nprint_path_hint'
        return subprocess.run(
            ["/bin/bash", "-c", script], capture_output=True, text=True, check=True
        ).stdout

    def test_hint_shows_the_export_line_when_bin_dir_is_missing_from_path(self):
        out = self.hint("/usr/bin:/bin")
        assert 'export PATH="$HOME/.claude/scripts/bin:$PATH"' in out

    def test_no_hint_when_bin_dir_is_on_path(self):
        assert self.hint("/usr/bin:/h/.claude/scripts/bin:/bin") == ""


PATH_FUNCTIONS = (
    "bin_dir_on_path",
    "backup_file",
    "bash_login_file",
    "ends_without_newline",
    "append_path_line",
    "strip_path_line",
    "clean_rc_file",
    "shell_rc_file",
    "rc_has_path_line",
    "add_bin_dir_to_path",
    "remove_path_line",
    "shell_rc_candidates",
    "remove_path_lines",
    "clean_shell_profiles",
    "print_path_hint",
)


def install_sh_value(name):
    return re.search(rf"^{name}='(.*)'$", (ROOT / "install.sh").read_text(), re.M).group(1)


def path_line():
    return install_sh_value("PATH_LINE")


def smart_compact_line():
    return install_sh_value("SMART_COMPACT_LINE")


class TestAddBinDirToPath(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home, True)
        self.bin = self.home / ".claude" / "scripts" / "bin"
        self.bin.mkdir(parents=True)

    def run_path(
        self, *calls, shell="/bin/zsh", path="/usr/bin:/bin", add_path="true", zdotdir=None
    ):
        functions = shell_functions("install.sh", *PATH_FUNCTIONS)
        line = path_line().replace("'", "'\\''")
        smart = smart_compact_line().replace("'", "'\\''")
        script = "\n".join(
            [
                "set -euo pipefail",
                INSTALL_PREAMBLE,
                f'HOME="{self.home}"',
                f'ZDOTDIR="{zdotdir}"' if zdotdir else "unset ZDOTDIR",
                f"SMART_COMPACT_LINE='{smart}'",
                f'SHELL="{shell}"',
                f'PATH="{path}"',
                f'BIN_DIR="{self.bin}"',
                f"ADD_PATH={add_path}",
                'PATH_RC=""',
                f"PATH_LINE='{line}'",
                functions,
                *calls,
            ]
        )
        return subprocess.run(
            ["/bin/bash", "-c", script], capture_output=True, text=True, check=True
        ).stdout

    def rc_lines(self, name=".zshrc"):
        rc = self.home / name
        return rc.read_text().splitlines() if rc.exists() else []

    def test_zsh_gets_the_line_in_zshrc(self):
        self.run_path("add_bin_dir_to_path")
        assert path_line() in self.rc_lines()

    def test_running_twice_adds_the_line_once(self):
        self.run_path("add_bin_dir_to_path", "add_bin_dir_to_path")
        assert self.rc_lines().count(path_line()) == 1

    def test_existing_rc_content_is_kept_and_backed_up(self):
        (self.home / ".zshrc").write_text("alias ll='ls -l'\n")
        self.run_path("add_bin_dir_to_path")
        assert self.rc_lines()[0] == "alias ll='ls -l'"
        backups = list(self.home.glob(".zshrc.bak.*"))
        assert len(backups) == 1 and backups[0].read_text() == "alias ll='ls -l'\n"

    def test_bash_gets_its_login_or_rc_file(self):
        self.run_path("add_bin_dir_to_path", shell="/bin/bash")
        name = ".bash_profile" if sys.platform == "darwin" else ".bashrc"
        assert path_line() in self.rc_lines(name)

    def test_nothing_changes_when_bin_dir_is_already_on_path(self):
        self.run_path("add_bin_dir_to_path", path=f"/usr/bin:{self.bin}")
        assert not (self.home / ".zshrc").exists()

    def test_no_path_option_leaves_the_rc_file_alone(self):
        self.run_path("add_bin_dir_to_path", add_path="false")
        assert not (self.home / ".zshrc").exists()

    def test_unknown_shell_gets_the_manual_hint(self):
        out = self.run_path("add_bin_dir_to_path", "print_path_hint", shell="/usr/bin/fish")
        assert not (self.home / ".zshrc").exists()
        assert 'export PATH="$HOME/.claude/scripts/bin:$PATH"' in out

    def test_after_adding_the_hint_says_to_open_a_new_terminal(self):
        out = self.run_path("add_bin_dir_to_path", "print_path_hint")
        assert "source" in out and ".zshrc" in out

    def test_the_added_line_puts_bin_dir_on_path(self):
        self.run_path("add_bin_dir_to_path")
        result = subprocess.run(
            ["/bin/bash", "-c", f'source "{self.home}/.zshrc"; echo "$PATH"'],
            env={"HOME": str(self.home), "PATH": "/usr/bin:/bin"},
            capture_output=True,
            text=True,
            check=True,
        )
        assert result.stdout.strip().split(":")[0] == str(self.bin)

    def test_uninstall_removes_only_our_line(self):
        (self.home / ".zshrc").write_text("alias ll='ls -l'\n")
        self.run_path("add_bin_dir_to_path", "remove_path_lines")
        assert path_line() not in self.rc_lines()
        assert "alias ll='ls -l'" in self.rc_lines()

    def test_uninstall_without_our_line_makes_no_backup(self):
        (self.home / ".zshrc").write_text("alias ll='ls -l'\n")
        self.run_path("remove_path_lines")
        assert list(self.home.glob(".zshrc.bak.*")) == []

    def test_install_then_uninstall_leaves_the_rc_file_unchanged(self):
        original = "alias ll='ls -l'\nexport EDITOR=vim\n"
        (self.home / ".zshrc").write_text(original)
        self.run_path("add_bin_dir_to_path", "remove_path_lines")
        assert (self.home / ".zshrc").read_text() == original

    def test_a_file_without_a_final_newline_gets_the_line_on_its_own(self):
        (self.home / ".zshrc").write_text("alias ll='ls -l'")
        self.run_path("add_bin_dir_to_path")
        assert self.rc_lines() == ["alias ll='ls -l'", path_line()]

    def test_two_backups_in_the_same_second_both_survive(self):
        rc = self.home / ".zshrc"
        rc.write_text("first\n")
        self.run_path(f'backup_file "{rc}"', f'echo second > "{rc}"', f'backup_file "{rc}"')
        backups = sorted(b.read_text() for b in self.home.glob(".zshrc.bak.*"))
        assert backups == ["first\n", "second\n"]

    def test_uninstall_keeps_the_original_when_smart_compact_and_path_lines_share_a_file(self):
        original = f"export SMART_COMPACT=observe\n{path_line()}\n"
        (self.home / ".zshrc").write_text(original)
        self.run_path(f'clean_rc_file "{self.home}/.zshrc"', "remove_path_lines")
        assert self.rc_lines() == []
        assert original in [b.read_text() for b in self.home.glob(".zshrc.bak.*")]

    def test_uninstall_cleans_the_zshrc_under_zdotdir(self):
        zdot = self.home / "zsh"
        zdot.mkdir()
        (zdot / ".zshrc").write_text(
            "export SMART_COMPACT=observe\nexport SMART_COMPACT_NOTES=keepme\n"
        )
        self.run_path("clean_shell_profiles", zdotdir=zdot)
        assert (zdot / ".zshrc").read_text() == "export SMART_COMPACT_NOTES=keepme\n"

    def test_a_bash_user_with_only_profile_keeps_using_profile(self):
        (self.home / ".profile").write_text("export A=1\n")
        out = self.run_path("bash_login_file")
        assert out.strip() == str(self.home / ".profile")
        assert not (self.home / ".bash_profile").exists()

    def test_a_bash_user_with_bash_login_keeps_using_it(self):
        (self.home / ".bash_login").write_text("export A=1\n")
        (self.home / ".profile").write_text("export B=1\n")
        assert self.run_path("bash_login_file").strip() == str(self.home / ".bash_login")

    def test_a_bash_user_with_no_login_file_gets_bash_profile(self):
        assert self.run_path("bash_login_file").strip() == str(self.home / ".bash_profile")

    def test_uninstall_removes_the_line_from_profile(self):
        (self.home / ".profile").write_text(f"export A=1\n{path_line()}\n")
        self.run_path("remove_path_lines")
        assert self.rc_lines(".profile") == ["export A=1"]

    @unittest.skipIf(os.geteuid() == 0, "root can write a read-only file")
    def test_a_read_only_rc_file_warns_and_does_not_stop_the_install(self):
        rc = self.home / ".zshrc"
        rc.write_text("alias ll='ls -l'\n")
        rc.chmod(0o444)
        self.home.chmod(0o555)
        self.addCleanup(self.home.chmod, 0o755)
        out = self.run_path("add_bin_dir_to_path", "print_path_hint", "echo finished")
        assert "Could not add" in out
        assert 'export PATH="$HOME/.claude/scripts/bin:$PATH"' in out
        assert out.rstrip().endswith("finished")
        assert rc.read_text() == "alias ll='ls -l'\n"

    def test_a_missing_zdotdir_folder_warns_and_does_not_stop_the_install(self):
        out = self.run_path("add_bin_dir_to_path", "echo finished", zdotdir=self.home / "nope")
        assert "Could not add" in out
        assert out.rstrip().endswith("finished")

    def test_a_symlinked_rc_file_stays_a_symlink(self):
        managed = self.home / "dotfiles" / "zshrc"
        managed.parent.mkdir()
        managed.write_text("alias ll='ls -l'\n")
        (self.home / ".zshrc").symlink_to(managed)
        self.run_path("add_bin_dir_to_path", "remove_path_lines")
        assert (self.home / ".zshrc").is_symlink()
        assert managed.read_text() == "alias ll='ls -l'\n"

    def test_the_line_returns_success_when_the_bin_folder_is_missing(self):
        shutil.rmtree(self.bin)
        result = subprocess.run(["/bin/bash", "-c", path_line()], capture_output=True)
        assert result.returncode == 0


class TestCtxGuardDashboardFromInstall(InstalledHome):
    def start_ctx_guard_dashboard(self, port, launcher=None):
        launcher = launcher or self.bin / "ctx-guard"
        env = {
            **os.environ,
            "HOME": str(self.home),
            "BROWSER": "/usr/bin/true",
            "PATH": "/usr/bin:/bin",
        }
        proc = subprocess.Popen(
            [sys.executable, str(launcher), "dashboard", "--port", str(port)],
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
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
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

    def homebrew_layout(self):
        keg = self.home / "brew" / "Cellar" / "claude-ctx-guard" / "1.0.0"
        (keg / "bin").mkdir(parents=True)
        shutil.copy(ROOT / "bin" / "ctx-guard", keg / "bin")
        for name in formula_dashboard_files():
            target = keg / "libexec" / "dashboard" / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / "dashboard" / name, target)
        linked = self.home / "brew" / "bin" / "ctx-guard"
        linked.parent.mkdir()
        linked.symlink_to(keg / "bin" / "ctx-guard")
        return linked

    def test_homebrew_ctx_guard_finds_its_dashboard_without_brew_on_path(self):
        port = free_port()
        proc = self.start_ctx_guard_dashboard(port, self.homebrew_layout())
        self.wait_until_serving(port, proc)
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

    def compiled_dashboard(self, mode, switch=""):
        environment = mock.patch.dict(os.environ, {"CTX_GUARD_COMPILED": switch})
        environment.start()
        self.addCleanup(environment.stop)
        binary = self.home / "ctx-guard-dashboard"
        binary.write_text("#!/bin/sh\n")
        binary.chmod(mode)
        module = self.load_ctx_guard()
        module.COMPILED_DASHBOARD = str(binary)
        return module, str(binary)

    def test_dashboard_runs_the_compiled_server_when_it_is_installed(self):
        module, binary = self.compiled_dashboard(0o755)
        command = module.dashboard_command("/x/dashboard/server.py", 9001)
        assert command == [binary, "--dir", "/x/dashboard", "--port", "9001"]

    def test_dashboard_runs_python_when_compiled_is_off(self):
        module, _ = self.compiled_dashboard(0o755, switch="off")
        command = module.dashboard_command("/x/dashboard/server.py", 9001)
        assert command[1:] == ["/x/dashboard/server.py", "--port", "9001"]

    def test_dashboard_runs_python_when_the_binary_is_not_executable(self):
        module, _ = self.compiled_dashboard(0o644)
        command = module.dashboard_command("/x/dashboard/server.py", 9001)
        assert command[1:] == ["/x/dashboard/server.py", "--port", "9001"]

    def run_with_exit(self, compiled_exit):
        module, binary = self.compiled_dashboard(0o755)
        calls = []

        def fake_run(command):
            calls.append(command)
            return mock.Mock(returncode=compiled_exit if command[0] == binary else 0)

        with mock.patch.object(module.subprocess, "run", fake_run), mock.patch("sys.stderr"):
            code = module.run_dashboard(
                [binary, "--dir", "/x/dashboard"], "/x/dashboard/server.py", 9001
            )
        return code, calls

    def test_a_failing_compiled_server_hands_over_to_python(self):
        code, calls = self.run_with_exit(1)
        assert code == 0
        assert len(calls) == 2
        assert calls[1][1:] == ["/x/dashboard/server.py", "--port", "9001"]

    def test_a_compiled_server_that_stops_cleanly_is_not_replaced(self):
        code, calls = self.run_with_exit(0)
        assert code == 0
        assert len(calls) == 1

    def test_a_compiled_server_stopped_by_a_signal_is_not_replaced(self):
        code, calls = self.run_with_exit(-15)
        assert code == -15
        assert len(calls) == 1


class TestNoPythonStubDashboard(InstalledHome):
    """Without Python, `ctx-guard dashboard` still reaches the compiled server."""

    def run_stub(self, *args, env=None):
        return subprocess.run(
            ["sh", str(ROOT / "bin" / "ctx-guard-no-python"), *args],
            env={"HOME": str(self.home), "PATH": "/usr/bin:/bin", **(env or {})},
            capture_output=True,
            text=True,
            timeout=10,
        )

    def install_fake_server(self):
        binary = self.home / ".claude" / "scripts" / "bin" / "ctx-guard-dashboard"
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_text('#!/bin/sh\necho "$@"\n')
        binary.chmod(0o755)

    def test_dashboard_starts_the_compiled_server(self):
        self.install_fake_server()
        result = self.run_stub("dashboard", "--port", "9001")
        folder = self.home / ".claude" / "scripts" / "dashboard"
        assert result.returncode == 0
        assert result.stdout == f"--dir {folder} --port 9001\n"

    def test_dashboard_uses_the_default_port(self):
        self.install_fake_server()
        assert self.run_stub("dashboard").stdout.endswith("--port 8765\n")

    def test_other_commands_still_need_python(self):
        self.install_fake_server()
        result = self.run_stub("status")
        assert result.returncode == 1
        assert "needs Python 3" in result.stderr

    def test_dashboard_needs_python_when_compiled_is_off(self):
        self.install_fake_server()
        result = self.run_stub("dashboard", env={"CTX_GUARD_COMPILED": "off"})
        assert result.returncode == 1
        assert "needs Python 3" in result.stderr

    def test_dashboard_needs_python_without_the_binary(self):
        result = self.run_stub("dashboard")
        assert result.returncode == 1
        assert "needs Python 3" in result.stderr


if __name__ == "__main__":
    unittest.main()


class TestUpdateRestartsDashboardServer(unittest.TestCase):
    """A running server keeps its old code, so update.sh stops it once server.py changed."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="ctx-guard-restart-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.ours = self.start_server(self.tmp / "ours" / "dashboard")
        self.other = self.start_server(self.tmp / "other" / "dashboard")

    def start_server(self, folder):
        folder.mkdir(parents=True)
        script = folder / "server.py"
        script.write_text("import time\ntime.sleep(60)\n")
        process = subprocess.Popen([sys.executable, str(script), "--port", "0"])
        self.addCleanup(self.stop, process)
        return process

    def stop(self, process):
        if process.poll() is None:
            process.kill()
        process.wait()

    def restart(self, updated, tray="false"):
        functions = shell_functions(
            "update.sh", "dashboard_server_pids", "restart_dashboard_server"
        )
        script = "\n".join(
            [
                'ok() { echo "$*"; }',
                "is_windows() { false; }",
                f"tray_is_running() {{ {tray}; }}",
                f'DASHBOARD_DIR="{self.tmp / "ours" / "dashboard"}"',
                f"DASHBOARD_SERVER_UPDATED={updated}",
                functions,
                "restart_dashboard_server",
            ]
        )
        environment = {**os.environ, "HOME": str(self.tmp / "home")}
        return subprocess.run(
            ["bash", "-c", script], capture_output=True, text=True, timeout=20, env=environment
        )

    def wait_for_exit(self, process):
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            return None
        return process.returncode

    def test_changed_server_stops_only_the_installed_copy(self):
        result = self.restart("true")
        assert self.wait_for_exit(self.ours) is not None
        assert self.other.poll() is None
        assert "ctx-guard dashboard" in result.stdout

    def test_a_process_that_only_names_the_file_keeps_running(self):
        script = self.tmp / "ours" / "dashboard" / "server.py"
        editor = subprocess.Popen(
            [sys.executable, "-c", "import time; time.sleep(60)", str(script)]
        )
        self.addCleanup(self.stop, editor)
        self.restart("true")
        assert self.wait_for_exit(self.ours) is not None
        assert editor.poll() is None

    def test_unchanged_server_keeps_running(self):
        result = self.restart("false")
        assert self.ours.poll() is None
        assert result.stdout == ""

    def start_compiled_server(self, folder, bin_dir=None):
        binary = (
            bin_dir or self.tmp / "home" / ".claude" / "scripts" / "bin"
        ) / "ctx-guard-dashboard"
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_text(f"#!{sys.executable}\nimport time\ntime.sleep(60)\n")
        binary.chmod(0o755)
        process = subprocess.Popen([str(binary), "--dir", str(folder), "--port", "0"])
        self.addCleanup(self.stop, process)
        return process

    def test_changed_server_stops_our_compiled_server_whatever_folder_it_serves(self):
        installed = self.start_compiled_server(self.tmp / "ours" / "dashboard")
        tray = self.start_compiled_server(
            self.tmp / "CtxGuard.app" / "Contents" / "Resources" / "dashboard"
        )
        other = self.start_compiled_server(
            self.tmp / "ours" / "dashboard", bin_dir=self.tmp / "elsewhere"
        )
        time.sleep(0.3)
        self.restart("true")
        assert self.wait_for_exit(installed) is not None
        assert self.wait_for_exit(tray) is not None
        assert other.poll() is None

    def test_message_says_the_tray_brings_it_back(self):
        result = self.restart("true", tray="true")
        assert "the tray starts the new one" in result.stdout
