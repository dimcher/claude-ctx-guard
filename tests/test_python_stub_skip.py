"""install.sh and update.sh never run the macOS python3 stub when the developer tools are missing.

The helper functions are cut out of each script and run in bash with a fake xcode-select and a
fake python3 that records when it is run. CTX_GUARD_MACOS_PYTHON_STUB points the stub path at
that fake, since the real /usr/bin/python3 cannot be replaced.
"""

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
SCRIPTS = ("install.sh", "update.sh")
FUNCTIONS = (
    "resolve_link",
    "developer_tools_missing",
    "is_macos_python_stub",
    "python_new_enough",
    "real_interpreter",
    "newest_python",
    "python3_works",
    "recorded_python",
)
FAKE_PYTHON = """#!/bin/sh
echo run >> "$0.ran"
case "$*" in *sys.executable*) echo "$0" ;; esac
exit 0
"""
FAKE_XCODE_SELECT = """#!/bin/sh
[ "$XCODE_SELECT_RESULT" = ok ] && { echo "$XCODE_SELECT_DIR"; exit 0; }
echo "xcode-select: error: unable to get active developer directory" >&2
exit 2
"""


def function_source(text, name):
    match = re.search(rf"^{name}\(\) \{{\n.*?^\}}\n", text, re.S | re.M)
    assert match, name
    return match.group(0)


def stub_variable(text):
    match = re.search(r"^MACOS_PYTHON_STUB=.*$", text, re.M)
    assert match
    return match.group(0)


def harness_source(script):
    text = (ROOT / script).read_text()
    parts = [stub_variable(text), "is_windows() { return 1; }", 'STATE_DIR="$HOME/state"']
    parts += [function_source(text, name) for name in FUNCTIONS]
    if script == "install.sh":
        parts.append(function_source(text, "real_python3"))
    parts.append("PYTHON_CANDIDATES=(python3.12 python3)")
    return "\n".join(parts) + "\n"


def write_tool(path, body):
    path.write_text(body)
    path.chmod(0o755)
    return path


class PythonStubSkip(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.stub_dir = self.tmp / "usrbin"
        self.other_dir = self.tmp / "other"
        self.tools = self.tmp / "tools"
        self.developer_dir = self.tmp / "Developer"
        for directory in (self.stub_dir, self.other_dir, self.tools):
            directory.mkdir()
        self.developer_dir.mkdir()
        self.stub = write_tool(self.stub_dir / "python3", FAKE_PYTHON)
        write_tool(self.tools / "xcode-select", FAKE_XCODE_SELECT)
        for name in ("head", "cat", "echo", "dirname", "readlink", "mkdir", "ln"):
            found = shutil.which(name)
            if found:
                (self.tools / name).symlink_to(found)

    def run_script(self, script, call, tools_ok, extra_dirs=()):
        path = os.pathsep.join([str(self.tools), *map(str, extra_dirs), str(self.stub_dir)])
        env = {
            "PATH": path,
            "HOME": str(self.tmp),
            "CTX_GUARD_MACOS_PYTHON_STUB": str(self.stub),
            "XCODE_SELECT_RESULT": "ok" if tools_ok else "fail",
            "XCODE_SELECT_DIR": str(self.developer_dir),
        }
        source = harness_source(script) + call + "\n"
        return subprocess.run(
            ["/bin/bash", "-c", source], env=env, capture_output=True, text=True, timeout=60
        )

    def stub_ran(self):
        return (self.stub_dir / "python3.ran").exists()

    def test_stub_is_skipped_without_developer_tools(self):
        for script in SCRIPTS:
            with self.subTest(script=script):
                result = self.run_script(script, "newest_python", tools_ok=False)
                assert result.returncode != 0 and result.stdout == "", result
                assert not self.stub_ran()

    def test_python3_works_does_not_run_the_stub_without_developer_tools(self):
        for script in SCRIPTS:
            with self.subTest(script=script):
                result = self.run_script(script, "python3_works", tools_ok=False)
                assert result.returncode != 0, result
                assert not self.stub_ran()

    def test_stub_is_used_when_developer_tools_are_installed(self):
        for script in SCRIPTS:
            with self.subTest(script=script):
                result = self.run_script(script, "newest_python", tools_ok=True)
                assert result.stdout.strip() == str(self.stub), result
                assert self.stub_ran()

    def test_stub_is_skipped_when_the_developer_folder_is_gone(self):
        shutil.rmtree(self.developer_dir)
        result = self.run_script("install.sh", "newest_python", tools_ok=True)
        assert result.returncode != 0 and not self.stub_ran(), result

    def test_python_without_xcode_select_is_never_skipped(self):
        (self.tools / "xcode-select").unlink()
        result = self.run_script("update.sh", "newest_python", tools_ok=False)
        assert result.stdout.strip() == str(self.stub), result

    def test_other_python_is_used_when_the_stub_is_skipped(self):
        other = write_tool(self.other_dir / "python3.12", FAKE_PYTHON)
        for script in SCRIPTS:
            with self.subTest(script=script):
                result = self.run_script(
                    script, "newest_python", tools_ok=False, extra_dirs=[self.other_dir]
                )
                assert result.stdout.strip() == str(other), result
                assert not self.stub_ran()

    def test_a_link_to_the_stub_is_skipped(self):
        link_dir = self.tmp / "links"
        link_dir.mkdir()
        (link_dir / "python3").symlink_to(self.stub)
        result = self.run_script(
            "install.sh", "newest_python", tools_ok=False, extra_dirs=[link_dir]
        )
        assert result.returncode != 0 and not self.stub_ran(), result

    def test_a_double_slash_path_to_the_stub_is_skipped(self):
        call = f'is_macos_python_stub "{self.stub_dir}//python3"'
        result = self.run_script("update.sh", call, tools_ok=False)
        assert result.returncode == 0, result

    def test_real_python3_is_empty_for_the_stub_and_set_for_other_pythons(self):
        stub_result = self.run_script("install.sh", "real_python3", tools_ok=False)
        assert stub_result.returncode != 0 and stub_result.stdout == "", stub_result
        write_tool(self.other_dir / "python3", FAKE_PYTHON)
        other = self.run_script(
            "install.sh", "real_python3", tools_ok=False, extra_dirs=[self.other_dir]
        )
        assert other.stdout.strip() == str(self.other_dir / "python3"), other

    def test_a_recorded_stub_is_ignored_without_developer_tools(self):
        for state in (self.tmp / "state", self.tmp / ".claude/context-guard"):
            state.mkdir(parents=True)
            (state / "python").write_text(f"{self.stub}\n")
        for script in SCRIPTS:
            with self.subTest(script=script):
                result = self.run_script(script, "recorded_python", tools_ok=False)
                assert result.returncode != 0 and result.stdout == "", result
                kept = self.run_script(script, "recorded_python", tools_ok=True)
                assert kept.stdout.strip() == str(self.stub), kept

    def test_preflight_does_not_run_the_stub(self):
        text = (ROOT / "install.sh").read_text()
        write_tool(self.tools / "git", "#!/bin/sh\nexit 0\n")
        call = (
            "info() { :; }; ok() { :; }; warn() { :; }; fail() { exit 9; }; resolve_python() { :; }\n"
            + function_source(text, "preflight")
            + "\npreflight"
        )
        result = self.run_script("install.sh", call, tools_ok=False)
        assert result.returncode == 0, result
        assert not self.stub_ran()


if __name__ == "__main__":
    unittest.main()
