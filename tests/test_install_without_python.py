"""install.sh and update.sh on a system without Python: the compiled hooks do all the work.

Each run gets a temp HOME and a PATH of links to plain tools with no python on it. curl and gh
are stubs serving a release asset built from target/release, and git clones a copy of this
checkout, so the real ~/.claude and the network are never touched.
"""

import io
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

from rust_parity import binary_path
from test_rust_binary_install import FAKE_CURL, FAKE_GH, sums_for

ROOT = Path(__file__).parent.parent
LISTED = tuple((ROOT / "scripts/rust-binaries.list").read_text().split())
PYTHON_WIRED = LISTED + ("recall",)
PYTHON_HOOK_COMMANDS = 9
TOOLS = (
    "bash",
    "sh",
    "env",
    "mkdir",
    "cp",
    "mv",
    "rm",
    "rmdir",
    "chmod",
    "cat",
    "head",
    "tail",
    "grep",
    "awk",
    "sed",
    "cut",
    "sort",
    "uniq",
    "tr",
    "date",
    "mktemp",
    "dirname",
    "basename",
    "readlink",
    "cmp",
    "diff",
    "shasum",
    "sha256sum",
    "perl",
    "tar",
    "gzip",
    "uname",
    "ls",
    "touch",
    "wc",
    "paste",
    "find",
    "ln",
    "id",
    "pgrep",
    "sleep",
    "tee",
    "expr",
    "true",
    "false",
    "stat",
    "timeout",
)
COMPILED_ONLY = re.compile(
    r'^\[ "\$\{CTX_GUARD_COMPILED:-\}" != off \] && \[ -x (\S+) \] && exec \1; exit 0$'
)
FAKE_LAUNCHCTL = """#!/bin/sh
[ "$1" = print ] && exit 113
exit 0
"""
FAKE_GIT = """#!/bin/sh
case "$1" in
  ls-remote) exit 0 ;;
  clone) for last; do :; done; exec cp -R "$FAKE_CLONE_SOURCE" "$last" ;;
esac
exec "{real}" "$@"
"""


def platform_name():
    if sys.platform == "darwin":
        return "macos"
    return "linux-aarch64" if platform.machine() in ("aarch64", "arm64") else "linux-x86_64"


def release_binaries_missing():
    return [name for name in LISTED if not binary_path(name).exists()]


def git(*args, cwd):
    env = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}
    command = ["git", "-c", "user.name=t", "-c", "user.email=t@t", *args]
    return subprocess.run(command, cwd=cwd, env=env, check=True, capture_output=True, text=True)


def checkout_files():
    listed = git("ls-files", "-z", "--cached", "--others", "--exclude-standard", cwd=ROOT).stdout
    return [name for name in listed.split("\0") if name and not name.startswith("tests/")]


def copy_checkout(dest):
    """A committed copy of this checkout without tests/, so a Python install skips the suite."""
    for name in checkout_files():
        source = ROOT / name
        if source.is_file():
            (dest / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, dest / name)
    git("init", "-q", cwd=dest)
    git("add", "-A", cwd=dest)
    git("commit", "-q", "-m", "copy", cwd=dest)


def stock_tool(name):
    """bash is the system one when there is one: macOS ships 3.2, which is what curl | bash runs."""
    if name == "bash" and Path("/bin/bash").exists():
        return "/bin/bash"
    return shutil.which(name)


def link_tools(directory):
    directory.mkdir(parents=True)
    for name in TOOLS:
        found = stock_tool(name)
        if found:
            (directory / name).symlink_to(found)
    (directory / "git").write_text(FAKE_GIT.replace("{real}", shutil.which("git")))
    (directory / "git").chmod(0o755)
    for name, body in (("curl", FAKE_CURL), ("gh", FAKE_GH), ("launchctl", FAKE_LAUNCHCTL)):
        (directory / name).write_text(body)
        (directory / name).chmod(0o755)


def asset_bytes(names):
    files = {name: binary_path(name).read_bytes() for name in names}
    archive_path = Path(tempfile.mkdtemp()) / "a.tar.gz"
    with tarfile.open(archive_path, "w:gz") as archive:
        for name, data in {**files, "SHA256SUMS": sums_for(files)}.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o755
            archive.addfile(info, fileobj=io.BytesIO(data))
    data = archive_path.read_bytes()
    shutil.rmtree(archive_path.parent)
    return data


@unittest.skipIf(sys.platform not in ("darwin", "linux"), "compiled hooks are macOS and Linux only")
@unittest.skipIf(release_binaries_missing(), "run cargo build --release --workspace first")
class NoPythonHarness(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.shared = Path(tempfile.mkdtemp())
        cls.clone = cls.shared / "clone"
        cls.clone.mkdir()
        copy_checkout(cls.clone)
        key = subprocess.run(
            [str(cls.clone / "scripts/rust-key.sh"), str(cls.clone)],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
        cls.asset = f"ctx-guard-bin-{key}-{platform_name()}.tar.gz"
        cls.asset_data = asset_bytes(LISTED)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.shared, ignore_errors=True)

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)
        self.home = self.root / "home"
        self.home.mkdir()
        self.tools = self.root / "tools"
        link_tools(self.tools)
        self.server = self.root / "server"
        (self.server / "assets").mkdir(parents=True)
        self.settings = self.home / ".claude/settings.json"
        self.bin_dir = self.home / ".claude/scripts/bin"

    def publish(self):
        (self.server / "assets" / self.asset).write_bytes(self.asset_data)
        url = f"https://github.com/dimcher/claude-ctx-guard/releases/download/v9.9.9/{self.asset}"
        release = {"draft": False, "prerelease": False, "assets": [{"name": self.asset}]}
        release["assets"][0]["browser_download_url"] = url
        (self.server / "releases.json").write_text(json.dumps([release]))

    def env(self, path):
        return {
            "HOME": str(self.home),
            "PATH": path,
            "FAKE_SERVER": str(self.server),
            "FAKE_CLONE_SOURCE": str(self.clone),
            "CTX_GUARD_REEXEC": "1",
            "CTX_GUARD_CLONE_DIR": str(self.clone),
            "CTX_GUARD_NO_PATH": "1",
            "TMPDIR": str(self.root),
        }

    def python_path(self):
        with_python = self.root / "with-python"
        with_python.mkdir(exist_ok=True)
        link = with_python / "python3"
        if not link.exists():
            link.symlink_to(sys.executable)
        return f"{self.tools}:{with_python}"

    def run_script(self, script, *args, path=None):
        command = [str(self.tools / "bash"), str(self.clone / script), *args]
        env = self.env(path or str(self.tools))
        return subprocess.run(command, capture_output=True, text=True, env=env, timeout=300)

    def install(self, *args, path=None):
        return self.run_script("install.sh", "--non-interactive", "--no-tray", *args, path=path)

    def update(self, path=None):
        return self.run_script("update.sh", path=path)

    def commands(self):
        hooks = json.loads(self.settings.read_text()).get("hooks", {})
        return [
            hook["command"] for entries in hooks.values() for e in entries for hook in e["hooks"]
        ]

    def assert_compiled_only(self):
        commands = self.commands()
        assert len(commands) == PYTHON_HOOK_COMMANDS, commands
        for command in commands:
            match = COMPILED_ONLY.match(command)
            assert match, command
            assert match.group(1).startswith(str(self.bin_dir)), command

    def assert_ok(self, result):
        assert result.returncode == 0, result.stdout + result.stderr


class TestInstallWithoutPython(NoPythonHarness):
    def test_the_tools_path_has_no_python(self):
        assert not [p for p in self.tools.iterdir() if p.name.startswith("python")]
        found = subprocess.run(
            [str(self.tools / "bash"), "-c", "command -v python3 python"],
            env={"PATH": str(self.tools)},
            capture_output=True,
        )
        assert found.returncode != 0

    def test_install_wires_compiled_only_commands(self):
        self.publish()
        result = self.install()
        self.assert_ok(result)
        self.assert_compiled_only()
        assert "Test suite" not in result.stdout
        assert "Compiled hooks passed their start-up checks" in result.stdout
        assert (self.home / ".claude/context-guard/python").read_text() == "\n"

    def test_the_wired_commands_run_the_binaries(self):
        self.publish()
        self.assert_ok(self.install())
        for command in self.commands():
            result = subprocess.run(
                [str(self.tools / "bash"), "-c", command],
                input='{"transcript_path": "/dev/null"}',
                capture_output=True,
                text=True,
                env={"HOME": str(self.home), "PATH": str(self.tools)},
                timeout=30,
            )
            assert result.returncode == 0, (command, result.stderr)

    def run_ctx_guard(self, *args):
        return subprocess.run(
            [str(self.bin_dir / "ctx-guard"), *args],
            capture_output=True,
            text=True,
            env={"HOME": str(self.home), "PATH": str(self.tools)},
            timeout=30,
        )

    def test_ctx_guard_runs_the_compiled_cli(self):
        self.publish()
        self.assert_ok(self.install())
        result = self.run_ctx_guard("help")
        assert result.returncode == 0, result.stderr
        assert "Usage: ctx-guard <subcommand>" in result.stdout

    def test_install_records_the_release_of_the_binaries(self):
        self.publish()
        self.assert_ok(self.install())
        state = self.home / ".claude/context-guard"
        assert (state / "rust-binaries.key").exists()
        assert (state / "rust-binaries.release").read_text().strip()

    def test_ctx_guard_runs_the_compiled_health_dashboard(self):
        self.publish()
        self.assert_ok(self.install())
        result = self.run_ctx_guard("health")
        assert "needs Python 3" not in result.stderr
        assert "Traceback" not in result.stderr

    def test_ctx_guard_says_it_needs_python_for_a_command_that_runs_a_python_hook(self):
        self.publish()
        self.assert_ok(self.install())
        (self.bin_dir / "idle-compact").unlink()
        result = self.run_ctx_guard("compact-session", "some-session")
        assert result.returncode == 1
        assert "needs Python 3" in result.stderr
        assert "Traceback" not in result.stderr

    def test_ctx_guard_without_the_compiled_cli_says_it_needs_python(self):
        self.publish()
        self.assert_ok(self.install())
        (self.bin_dir / "ctx-guard-cli").unlink()
        result = self.run_ctx_guard("status")
        assert result.returncode == 1
        assert "needs Python 3" in result.stderr
        assert "Traceback" not in result.stderr

    def test_without_binaries_install_fails_and_settings_stay_as_they_were(self):
        self.settings.parent.mkdir(parents=True)
        original = b'{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "x"}]}]}}'
        self.settings.write_bytes(original)
        result = self.install()
        assert result.returncode != 0
        assert "install Python 3" in result.stdout + result.stderr
        assert "Rust" in result.stdout + result.stderr
        assert self.settings.read_bytes() == original
        assert list(self.settings.parent.glob("settings.json.bak.*")) == []

    def test_a_named_python_that_does_not_run_still_fails(self):
        self.publish()
        env_path = str(self.tools)
        command = [str(self.tools / "bash"), str(self.clone / "install.sh"), "--non-interactive"]
        env = {**self.env(env_path), "CTX_GUARD_PYTHON": "/nowhere/python3"}
        result = subprocess.run(command, capture_output=True, text=True, env=env, timeout=300)
        assert result.returncode != 0
        assert "is not a usable Python 3.10 or newer" in result.stdout + result.stderr
        assert not self.settings.exists()


class TestUpdateWithoutPython(NoPythonHarness):
    def setUp(self):
        super().setUp()
        self.publish()
        self.assert_ok(self.install())

    def test_update_rewires_compiled_only_commands(self):
        self.settings.write_text("{}\n")
        (self.bin_dir / "ctx-guard").unlink()
        result = self.update()
        self.assert_ok(result)
        self.assert_compiled_only()
        assert "needs Python 3" in (self.bin_dir / "ctx-guard").read_text()

    def test_update_with_python_switches_to_the_python_commands(self):
        self.settings.write_text("{}\n")
        (self.bin_dir / "ctx-guard").unlink()
        self.assert_ok(self.update(path=self.python_path()))
        commands = self.commands()
        assert len(commands) == PYTHON_HOOK_COMMANDS, commands
        assert all(COMPILED_ONLY.match(command) is None for command in commands)
        assert all(command.endswith(PYTHON_WIRED) for command in commands), commands
        assert "needs Python 3" not in (self.bin_dir / "ctx-guard").read_text()

    def test_update_with_a_named_python_that_does_not_run_leaves_settings(self):
        self.settings.write_text("{}\n")
        record = self.home / ".claude/context-guard/python"
        record.write_text("/before/python3\n")
        env = {**self.env(str(self.tools)), "CTX_GUARD_PYTHON": "/nowhere/python3"}
        command = [str(self.tools / "bash"), str(self.clone / "update.sh")]
        result = subprocess.run(command, capture_output=True, text=True, env=env, timeout=300)
        assert "settings.json was not refreshed" in result.stdout + result.stderr
        assert self.settings.read_text() == "{}\n"
        assert record.read_text() == "/before/python3\n"

    def test_update_without_binaries_fails_and_leaves_settings(self):
        self.settings.write_text("{}\n")
        (self.bin_dir / "ctx-guard").unlink()
        (self.server / "releases.json").unlink()
        (self.home / ".claude/context-guard/rust-binaries.key").write_text("other\n")
        result = self.update()
        assert result.returncode != 0
        assert "gh auth login" in result.stderr
        assert "install Rust" in result.stderr
        assert self.settings.read_text() == "{}\n"


class TestUninstallWithoutPython(NoPythonHarness):
    FOREIGN = {"type": "command", "command": "echo mine"}

    def setUp(self):
        super().setUp()
        self.publish()
        self.assert_ok(self.install())
        settings = json.loads(self.settings.read_text())
        settings["hooks"]["Stop"] = [{"hooks": [self.FOREIGN]}]
        settings["hooks"]["UserPromptSubmit"].append({"hooks": [self.FOREIGN]})
        self.settings.write_text(json.dumps(settings, indent=2))

    def test_uninstall_removes_our_entries_and_keeps_foreign_ones(self):
        result = self.install("--uninstall")
        self.assert_ok(result)
        assert "Removed hook entries from settings.json" in result.stdout
        hooks = json.loads(self.settings.read_text())["hooks"]
        assert hooks == {
            "Stop": [{"hooks": [self.FOREIGN]}],
            "UserPromptSubmit": [{"hooks": [self.FOREIGN]}],
        }
        assert not self.bin_dir.exists()


class TestInstallWithPythonAfterNoPython(NoPythonHarness):
    def test_a_python_install_replaces_the_compiled_only_commands(self):
        self.publish()
        self.assert_ok(self.install())
        result = self.install(path=self.python_path())
        self.assert_ok(result)
        commands = self.commands()
        assert len(commands) == PYTHON_HOOK_COMMANDS, commands
        assert all(COMPILED_ONLY.match(command) is None for command in commands)
        assert all(" -S " in command or "idle-compact" in command for command in commands)


if __name__ == "__main__":
    unittest.main()
