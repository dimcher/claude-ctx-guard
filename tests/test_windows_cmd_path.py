"""install.sh on Windows: the ctx-guard.cmd wrapper and the user PATH entry for CMD and PowerShell."""

import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
INSTALL_SH = ROOT / "install.sh"
FUNCTIONS = (
    "windows_shim_text",
    "install_windows_shim",
    "remove_windows_shim",
    "add_bin_dir_to_windows_path",
    "remove_bin_dir_from_windows_path",
    "print_windows_path_hint",
)


def shell_function(name):
    text = INSTALL_SH.read_text()
    return re.search(rf"^{name}\(\) \{{.*?^\}}", text, re.S | re.M).group(0)


class WindowsCmdPathTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.bin = self.root / "bin"
        self.state = self.root / "state"
        self.bin.mkdir()
        self.calls = self.root / "calls"

    def tearDown(self):
        self.tmp.cleanup()

    def run_shell(
        self, *lines, path_result="added", path_status=0, compiled_only="false", add_path="true"
    ):
        script = "\n".join(
            [
                "set -euo pipefail",
                'ok() { echo "OK $*"; }',
                'warn() { echo "WARN $*"; }',
                "is_windows() { return 0; }",
                "windows_path() { printf '%s\\n' \"$1\" | tr / '\\\\'; }",
                f'windows_user_path() {{ echo "$1" >> "{self.calls}"; echo {path_result}; return {path_status}; }}',
                f'BIN_DIR="{self.bin}"',
                f'STATE_DIR="{self.state}"',
                f'CMD_SHIM="{self.bin}/ctx-guard.cmd"',
                f'WINDOWS_PATH_RECORD="{self.state}/windows-user-path"',
                'PYTHON_BIN="C:/Py/python.exe"',
                f"COMPILED_ONLY={compiled_only}",
                f"ADD_PATH={add_path}",
                "WINDOWS_PATH_ON=false",
                *(shell_function(name) for name in FUNCTIONS),
                *lines,
            ]
        )
        return subprocess.run(
            ["bash", "-c", script], capture_output=True, text=True, check=True
        ).stdout

    def path_calls(self):
        return self.calls.read_text().split() if self.calls.exists() else []

    def test_the_wrapper_runs_the_install_time_python_and_falls_back_to_the_compiled_cli(self):
        self.run_shell("install_windows_shim")
        text = (self.bin / "ctx-guard.cmd").read_bytes().decode()
        assert text.startswith("@echo off\r\n")
        assert "claude-ctx-guard" in text
        assert 'if not exist "C:\\Py\\python.exe" goto compiled\r\n' in text
        assert '"C:\\Py\\python.exe" "%~dp0ctx-guard" %*\r\n' in text
        assert text.endswith(':compiled\r\n"%~dp0ctx-guard-cli.exe" %*\r\n')

    def test_without_python_the_wrapper_only_runs_the_compiled_cli(self):
        self.run_shell("install_windows_shim", compiled_only="true")
        text = (self.bin / "ctx-guard.cmd").read_bytes().decode()
        assert "python" not in text
        assert text.endswith('\r\n"%~dp0ctx-guard-cli.exe" %*\r\n')

    def test_a_ctx_guard_cmd_that_is_not_ours_is_left_alone(self):
        (self.bin / "ctx-guard.cmd").write_text("@echo mine\n")
        out = self.run_shell("install_windows_shim", "remove_windows_shim")
        assert (self.bin / "ctx-guard.cmd").read_text() == "@echo mine\n"
        assert "is not ours" in out

    def test_uninstall_removes_our_wrapper(self):
        self.run_shell("install_windows_shim", "remove_windows_shim")
        assert not (self.bin / "ctx-guard.cmd").exists()

    def test_adding_the_folder_records_it_so_uninstall_may_take_it_out(self):
        out = self.run_shell("add_bin_dir_to_windows_path", 'echo "on=$WINDOWS_PATH_ON"')
        assert (self.state / "windows-user-path").read_text().strip() == str(self.bin).replace(
            "/", "\\"
        )
        assert "on=true" in out
        assert "Windows user PATH" in out

    def test_a_folder_already_on_the_path_is_not_recorded_as_ours(self):
        out = self.run_shell(
            "add_bin_dir_to_windows_path", 'echo "on=$WINDOWS_PATH_ON"', path_result="present"
        )
        assert not (self.state / "windows-user-path").exists()
        assert "on=true" in out

    def test_a_failed_path_change_warns_and_records_nothing(self):
        out = self.run_shell("add_bin_dir_to_windows_path", path_result="", path_status=1)
        assert not (self.state / "windows-user-path").exists()
        assert "WARN Could not add" in out

    def test_no_path_leaves_the_user_path_alone(self):
        self.run_shell("add_bin_dir_to_windows_path", add_path="false")
        assert self.path_calls() == []

    def test_uninstall_does_not_touch_a_path_entry_it_did_not_add(self):
        self.run_shell("remove_bin_dir_from_windows_path")
        assert self.path_calls() == []

    def test_uninstall_takes_out_the_entry_it_added(self):
        self.state.mkdir()
        (self.state / "windows-user-path").write_text("C:\\bin\n")
        out = self.run_shell("remove_bin_dir_from_windows_path", path_result="removed")
        assert self.path_calls() == ["Remove"]
        assert not (self.state / "windows-user-path").exists()
        assert "Removed" in out

    def test_a_failed_removal_keeps_the_record_and_says_how_to_do_it_by_hand(self):
        self.state.mkdir()
        (self.state / "windows-user-path").write_text("C:\\bin\n")
        out = self.run_shell("remove_bin_dir_from_windows_path", path_result="", path_status=1)
        assert (self.state / "windows-user-path").exists()
        assert "Environment Variables" in out

    def test_the_summary_says_ctx_guard_runs_in_cmd_and_powershell(self):
        out = self.run_shell("WINDOWS_PATH_ON=true", "print_windows_path_hint")
        assert "CMD and PowerShell: open a new window" in out
        assert "http://127.0.0.1:8765" in out

    def test_without_the_path_entry_the_summary_gives_the_full_path(self):
        out = self.run_shell("print_windows_path_hint")
        assert "ctx-guard.cmd" in out


if __name__ == "__main__":
    unittest.main()
