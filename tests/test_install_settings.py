#!/usr/bin/env python3
"""Tests for the settings.json merge done by install.sh and the Homebrew formula."""

import hashlib
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).parent.parent
HOOKS_DIR = ROOT / "hooks"
INSTALL_SH = ROOT / "install.sh"
SETTINGS_SCRIPT = HOOKS_DIR / "ctx_guard_settings.py"

EXPECTED_TIMEOUTS = {
    "PreToolUse": 30,
    "SessionStart": 15,
    "Notification": 15,
    "UserPromptSubmit": 15,
}


MERGE_FUNCTIONS = (
    "helper_backs_up_settings",
    "backup_settings_for_old_helper",
    "settings_tool",
    "merge_settings",
)


def merge_settings_function():
    text = INSTALL_SH.read_text()
    return "\n".join(
        re.search(rf"^{name}\(\) \{{.*?^\}}", text, re.S | re.M).group(0)
        for name in MERGE_FUNCTIONS
    )


def run_install_merge(home):
    script = "\n".join(
        [
            "set -e",
            "info() { :; }",
            "ok() { :; }",
            'fail() { echo "$*" >&2; exit 1; }',
            f'HOME="{home}"',
            f'PYTHON_BIN="{sys.executable}"',
            f'SETTINGS_FILE="{home}/.claude/settings.json"',
            f'HOOKS_DIR="{HOOKS_DIR}"',
            merge_settings_function(),
            "merge_settings",
        ]
    )
    subprocess.run(
        ["bash", "-c", script],
        check=True,
        capture_output=True,
        text=True,
        env={**os.environ, "HOME": str(home)},
    )
    return json.loads((Path(home) / ".claude" / "settings.json").read_text())


def our_entries(settings, event):
    return [
        e
        for e in settings["hooks"][event]
        if any(
            "context-guard" in h["command"]
            or "ctxwarn" in h["command"]
            or "idle-compact" in h["command"]
            for h in e["hooks"]
        )
    ]


class TestInstallMergeSettings(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.mkdtemp()

    def test_wires_session_start_compact(self):
        settings = run_install_merge(self.home)
        entry = our_entries(settings, "SessionStart")[0]
        assert entry["matcher"] == "compact"
        assert entry["hooks"][0]["command"].endswith("/context-guard")

    def test_sets_timeouts_on_every_event(self):
        settings = run_install_merge(self.home)
        for event, timeout in EXPECTED_TIMEOUTS.items():
            with self.subTest(event=event):
                assert our_entries(settings, event)[0]["hooks"][0]["timeout"] == timeout

    def test_keeps_existing_matchers(self):
        settings = run_install_merge(self.home)
        assert our_entries(settings, "PreToolUse")[0]["matcher"] == "Bash|Read"
        assert our_entries(settings, "Notification")[0]["matcher"] == "idle_prompt"
        assert "matcher" not in our_entries(settings, "UserPromptSubmit")[0]

    def test_second_run_changes_nothing(self):
        first = run_install_merge(self.home)
        second = run_install_merge(self.home)
        assert first == second

    def test_old_entries_are_replaced_and_foreign_hooks_kept(self):
        settings_path = Path(self.home) / ".claude" / "settings.json"
        settings_path.parent.mkdir(parents=True)
        old = {
            "hooks": {
                "PreToolUse": [
                    {
                        "matcher": "Bash|Read",
                        "hooks": [
                            {
                                "type": "command",
                                "command": "/usr/bin/python3 /home/u/.claude/scripts/hooks/context-guard",
                            }
                        ],
                    },
                    {"matcher": "Edit", "hooks": [{"type": "command", "command": "/bin/other"}]},
                ],
                "Stop": [{"hooks": [{"type": "command", "command": "/bin/stop"}]}],
            }
        }
        settings_path.write_text(json.dumps(old))
        settings = run_install_merge(self.home)
        commands = [h["command"] for e in settings["hooks"]["PreToolUse"] for h in e["hooks"]]
        assert "/usr/bin/python3 /home/u/.claude/scripts/hooks/context-guard" not in commands
        assert "/bin/other" in commands
        assert len(our_entries(settings, "PreToolUse")) == 1
        assert old["hooks"]["Stop"][0] in settings["hooks"]["Stop"]

    def test_wires_the_stop_snapshot_with_a_short_timeout(self):
        settings = run_install_merge(self.home)
        snapshot = [
            h
            for e in settings["hooks"]["Stop"]
            for h in e["hooks"]
            if h["command"].endswith("/session-snapshot")
        ]
        assert [h["timeout"] for h in snapshot] == [10]

    def test_script_takes_python_path_from_argument(self):
        settings_path = Path(self.home) / "settings.json"
        subprocess.run(
            [sys.executable, str(SETTINGS_SCRIPT), str(settings_path), "/h", "/opt/py"],
            check=True,
            env={**os.environ, "HOME": self.home},
        )
        settings = json.loads(settings_path.read_text())
        assert (
            settings["hooks"]["Notification"][0]["hooks"][0]["command"]
            == f"[ -f /h/idle-compact ] || exit 0; {compiled_prefix('idle-compact', self.home)}exec /opt/py /h/idle-compact"
        )


if __name__ == "__main__":
    unittest.main()


def compiled_prefix(name, home=None):
    binary = shlex.quote(os.path.join(home or os.path.expanduser("~"), ".claude/scripts/bin", name))
    return (
        f'[ "${{CTX_GUARD_COMPILED:-}}" != off ] && [ -x {binary} ] && '
        f"{{ {binary}; s=$?; [ $s -eq 126 ] || [ $s -eq 127 ] || exit $s; }}; "
    )


def old_compiled_prefix(name, home=None):
    binary = shlex.quote(os.path.join(home or os.path.expanduser("~"), ".claude/scripts/bin", name))
    return f'[ "${{CTX_GUARD_COMPILED:-}}" != off ] && [ -x {binary} ] && exec {binary}; '


def merged(settings):
    sys.path.insert(0, str(HOOKS_DIR))
    import ctx_guard_settings

    return ctx_guard_settings.merge_hooks(settings, "/h", "/usr/bin/python3")


class TestMergeShapes(unittest.TestCase):
    def test_hooks_as_list_is_left_alone(self):
        assert merged({"hooks": []}) == {"hooks": []}

    def test_hooks_as_string_is_left_alone(self):
        assert merged({"hooks": "x"}) == {"hooks": "x"}

    def test_event_value_not_a_list_is_left_alone(self):
        settings = merged({"hooks": {"PreToolUse": "weird", "Stop": 3}})
        assert settings["hooks"]["PreToolUse"] == "weird"
        assert settings["hooks"]["Stop"] == 3
        assert "SessionStart" in settings["hooks"]

    def test_odd_entries_are_kept_without_crashing(self):
        odd = ["text", {"hooks": "nope"}, {"hooks": [None, "x"]}]
        settings = merged({"hooks": {"Notification": list(odd)}})
        assert settings["hooks"]["Notification"][:3] == odd
        assert len(settings["hooks"]["Notification"]) == 4

    def test_unrelated_hook_with_marker_in_path_is_kept(self):
        mine = {"type": "command", "command": "/opt/context-guard-tools/audit.sh"}
        settings = merged({"hooks": {"PreToolUse": [{"hooks": [mine]}]}})
        commands = [h["command"] for e in settings["hooks"]["PreToolUse"] for h in e["hooks"]]
        assert mine["command"] in commands
        assert len(commands) == 2

    def test_old_layout_hook_in_our_hooks_dir_is_replaced(self):
        old = {"type": "command", "command": "python3 /home/u/.claude/scripts/hooks/ctxwarn"}
        settings = merged({"hooks": {"UserPromptSubmit": [{"hooks": [old]}]}})
        commands = [h["command"] for e in settings["hooks"]["UserPromptSubmit"] for h in e["hooks"]]
        assert commands == [
            f"[ -f /h/ctxwarn ] || exit 0; {compiled_prefix('ctxwarn')}exec /usr/bin/python3 -S /h/ctxwarn",
            f"[ -f /h/ctx-status ] || exit 0; {compiled_prefix('ctx-status')}exec /usr/bin/python3 -S /h/ctx-status",
            f"[ -f /h/recall ] || exit 0; {compiled_prefix('recall')}exec /usr/bin/python3 -S /h/recall",
        ]

    def test_idle_compact_starts_without_s(self):
        settings = merged({})
        commands = [h["command"] for e in settings["hooks"]["Notification"] for h in e["hooks"]]
        assert commands == [
            f"[ -f /h/idle-compact ] || exit 0; {compiled_prefix('idle-compact')}exec /usr/bin/python3 /h/idle-compact"
        ]

    def test_context_guard_covers_bash_and_read_by_default(self):
        settings = merged({})
        assert self.pre_tool_matchers(settings) == ["Bash|Read"]

    def test_context_guard_skips_bash_when_wrapper_is_off(self):
        settings = merged({"env": {"CONTEXT_GUARD_BASH_WRAP": "off"}})
        assert self.pre_tool_matchers(settings) == ["Read"]

    def test_context_guard_keeps_bash_when_wrapper_is_auto(self):
        settings = merged({"env": {"CONTEXT_GUARD_BASH_WRAP": "auto"}})
        assert self.pre_tool_matchers(settings) == ["Bash|Read"]

    def pre_tool_matchers(self, settings):
        return [e.get("matcher") for e in settings["hooks"]["PreToolUse"]]


def shell_function(name):
    text = INSTALL_SH.read_text()
    return re.search(rf"^{name}\(\) \{{.*?^\}}", text, re.S | re.M).group(0)


def run_settings_removal(settings_path, hooks_dir, home):
    script = "\n".join(
        [
            "set -e",
            "ok() { echo OK; }",
            "warn() { echo WARN; }",
            f'HOOKS_DIR="{hooks_dir}"',
            f'SETTINGS_FILE="{settings_path}"',
            re.search(r"^MACOS_PYTHON_STUB=.*$", INSTALL_SH.read_text(), re.M).group(0),
            shell_function("resolve_link"),
            shell_function("developer_tools_missing"),
            shell_function("is_macos_python_stub"),
            shell_function("real_python3"),
            shell_function("settings_tool"),
            shell_function("settings_module"),
            shell_function("report_settings_removal"),
            shell_function("remove_settings_entries"),
            "remove_settings_entries",
        ]
    )
    return subprocess.run(
        ["bash", "-c", script],
        check=True,
        capture_output=True,
        text=True,
        cwd=home,
        env={**os.environ, "HOME": home},
    ).stdout


def python_search_functions():
    text = INSTALL_SH.read_text()
    return re.search(r"^PYTHON_CANDIDATES=.*?(?=^resolve_python\(\) \{)", text, re.S | re.M).group(
        0
    )


def fake_python(folder, name):
    path = Path(folder) / name
    path.write_text(f"#!/bin/sh\necho {path}\n")
    path.chmod(0o755)
    return path


def newest_python_on(path_dir):
    script = python_search_functions() + "\nnewest_python\n"
    result = subprocess.run(
        ["/bin/bash", "-c", script], capture_output=True, text=True, env={"PATH": str(path_dir)}
    )
    return result.stdout.strip()


class TestPythonChoice(unittest.TestCase):
    def test_newest_versioned_python_wins_over_plain_python3(self):
        with tempfile.TemporaryDirectory() as folder:
            fake_python(folder, "python3")
            fake_python(folder, "python3.11")
            newest = fake_python(folder, "python3.13")
            assert newest_python_on(folder) == str(newest)

    def test_plain_python3_is_the_fallback(self):
        with tempfile.TemporaryDirectory() as folder:
            plain = fake_python(folder, "python3")
            assert newest_python_on(folder) == str(plain)


def run_hook_command(hooks_dir):
    """Builds and runs the command under an empty HOME, so a binary installed on this machine is never run."""
    with tempfile.TemporaryDirectory() as home:
        command = command_built_under(home, hooks_dir)
        return subprocess.run(
            ["/bin/sh", "-c", command],
            input="{}",
            capture_output=True,
            text=True,
            env={**os.environ, "HOME": home},
        )


def command_built_under(home, hooks_dir):
    old_home = os.environ["HOME"]
    os.environ["HOME"] = home
    try:
        settings = merged_with(hooks_dir)
    finally:
        os.environ["HOME"] = old_home
    return settings["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"]


def merged_with(hooks_dir):
    sys.path.insert(0, str(HOOKS_DIR))
    import ctx_guard_settings

    return ctx_guard_settings.merge_hooks({}, hooks_dir, sys.executable)


class TestMissingScript(unittest.TestCase):
    def test_hook_exits_zero_when_its_script_is_gone(self):
        with tempfile.TemporaryDirectory() as folder:
            result = run_hook_command(folder)
        assert result.returncode == 0
        assert result.stderr == ""

    def test_uninstall_removes_the_guarded_commands(self):
        import ctx_guard_settings

        settings = ctx_guard_settings.remove_hooks(merged_with("/h"))
        assert settings.get("hooks", {}) == {}

    def test_hook_runs_its_script_when_present(self):
        with tempfile.TemporaryDirectory() as folder:
            Path(folder, "ctxwarn").write_text("import sys\nprint('ran')\nsys.exit(3)\n")
            result = run_hook_command(folder)
        assert (result.returncode, result.stdout.strip()) == (3, "ran")


class TestUninstallSettings(unittest.TestCase):
    def run_uninstall_removal(self, settings):
        home = tempfile.mkdtemp()
        settings_path = Path(home) / "settings.json"
        settings_path.write_text(json.dumps(settings))
        run_settings_removal(settings_path, HOOKS_DIR, home)
        return json.loads(settings_path.read_text())

    def test_unrelated_hook_with_marker_in_path_survives_uninstall(self):
        other = {"type": "command", "command": "/opt/context-guard-tools/audit.sh"}
        ours = {
            "type": "command",
            "command": "/usr/bin/python3 /home/u/.claude/scripts/hooks/context-guard",
        }
        result = self.run_uninstall_removal({"hooks": {"PreToolUse": [{"hooks": [other, ours]}]}})
        assert result["hooks"]["PreToolUse"] == [{"hooks": [other]}]

    def test_our_hooks_and_empty_events_are_removed(self):
        ours = {
            "type": "command",
            "command": "/usr/bin/python3 /home/u/.claude/scripts/hooks/idle-compact",
        }
        result = self.run_uninstall_removal({"hooks": {"Notification": [{"hooks": [ours]}]}})
        assert "hooks" not in result

    def test_windows_hooks_dir_with_backslashes_is_ours(self):
        sys.path.insert(0, str(HOOKS_DIR))
        import ctx_guard_settings

        assert ctx_guard_settings.is_known_hooks_dir(r"C:\Users\x\.claude\scripts\hooks", "")

    def test_odd_shapes_survive_uninstall(self):
        result = self.run_uninstall_removal({"hooks": {"Stop": "x"}})
        assert result["hooks"] == {"Stop": "x"}

    def test_missing_module_warns_and_keeps_settings(self):
        home = tempfile.mkdtemp()
        settings_path = Path(home) / "settings.json"
        original = {
            "hooks": {
                "Notification": [{"hooks": [{"type": "command", "command": "/h/idle-compact"}]}]
            }
        }
        settings_path.write_text(json.dumps(original))
        output = run_settings_removal(settings_path, Path(home) / "no-hooks", home)
        assert "WARN" in output
        assert json.loads(settings_path.read_text()) == original


class TestCompiledSwitch(unittest.TestCase):
    """CTX_GUARD_COMPILED=off makes a wired hook run its Python script even when a binary is present."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: subprocess.run(["rm", "-r", str(self.root)]))
        self.home = self.root / "home"
        bin_dir = self.home / ".claude/scripts/bin"
        bin_dir.mkdir(parents=True)
        binary = bin_dir / "bash-budget"
        binary.write_text("#!/bin/sh\necho compiled\n")
        binary.chmod(0o755)
        self.hooks = self.root / "hooks"
        self.hooks.mkdir()
        (self.hooks / "bash-budget").write_text("print('python')\n")

    def run_hook(self, **env):
        sys.path.insert(0, str(Path(__file__).parent.parent / "hooks"))
        import ctx_guard_settings

        full_env = {"PATH": os.environ["PATH"], "HOME": str(self.home), **env}
        old_home = os.environ["HOME"]
        os.environ["HOME"] = str(self.home)
        try:
            command = ctx_guard_settings.hook_command(
                sys.executable, str(self.hooks), "bash-budget"
            )
        finally:
            os.environ["HOME"] = old_home
        return subprocess.run(
            ["sh", "-c", command], capture_output=True, text=True, env=full_env
        ).stdout.strip()

    def test_binary_runs_by_default(self):
        assert self.run_hook() == "compiled"

    def test_switch_off_runs_the_python_hook(self):
        assert self.run_hook(CTX_GUARD_COMPILED="off") == "python"

    def test_any_other_value_keeps_the_binary(self):
        assert self.run_hook(CTX_GUARD_COMPILED="on") == "compiled"


class TestSettingsTool(unittest.TestCase):
    """install.sh and update.sh run the ctx-guard-settings binary when it is there, else the
    Python module, and fall back to Python when the binary cannot be started."""

    ROOT = Path(__file__).parent.parent

    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: subprocess.run(["rm", "-r", str(self.home)]))
        self.python = self.home / "fake-python"
        self.python.write_text('#!/bin/sh\necho "python $*"\n')
        self.python.chmod(0o755)

    def add_binary(self, status, mode=0o755):
        binary = self.home / ".claude/scripts/bin/ctx-guard-settings"
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_text(f'#!/bin/sh\necho "binary $*"\nexit {status}\n')
        binary.chmod(mode)

    def function_text(self, script):
        text = (self.ROOT / script).read_text()
        return re.search(r"^settings_tool\(\) \{.*?^\}", text, re.S | re.M).group(0)

    def run_tool(self, script, python=None, **env):
        python = self.python if python is None else python
        call = f'settings_tool "{python}" module.py --remove "a b"'
        shell = f"set -e\n{self.function_text(script)}\n{call}\n"
        full_env = {"PATH": os.environ["PATH"], "HOME": str(self.home), **env}
        result = subprocess.run(["bash", "-c", shell], capture_output=True, text=True, env=full_env)
        return result.returncode, result.stdout.splitlines()

    def check_all(self, expected, python=None, **env):
        for script in ("install.sh", "update.sh"):
            with self.subTest(script=script):
                assert self.run_tool(script, python, **env) == expected

    def test_python_runs_without_a_binary(self):
        self.check_all((0, ["python module.py --remove a b"]))

    def test_binary_runs_when_present(self):
        self.add_binary(0)
        self.check_all((0, ["binary --remove a b"]))

    def test_binary_failure_is_passed_on(self):
        self.add_binary(2)
        self.check_all((2, ["binary --remove a b"]))

    def test_binary_that_cannot_start_falls_back(self):
        for status in (126, 127):
            with self.subTest(status=status):
                self.add_binary(status)
                self.check_all((0, ["binary --remove a b", "python module.py --remove a b"]))

    def test_switch_off_runs_python(self):
        self.add_binary(0)
        self.check_all((0, ["python module.py --remove a b"]), CTX_GUARD_COMPILED="off")

    def test_binary_without_exec_bit_is_skipped(self):
        self.add_binary(0, mode=0o644)
        self.check_all((0, ["python module.py --remove a b"]))

    def test_without_python_the_binary_runs_even_when_switched_off(self):
        self.add_binary(0)
        self.check_all((0, ["binary --remove a b"]), python="", CTX_GUARD_COMPILED="off")

    def test_without_python_or_binary_the_tool_reports_127(self):
        self.check_all((127, []), python="")


class TestCompiledOnlyCommand(unittest.TestCase):
    """With no Python, a wired hook runs its binary alone and stays quiet when it cannot."""

    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: subprocess.run(["rm", "-r", str(self.home)]))
        sys.path.insert(0, str(Path(__file__).parent.parent / "hooks"))
        import ctx_guard_settings

        self.settings = ctx_guard_settings

    def add_binary(self, status):
        binary = self.home / ".claude/scripts/bin/bash-budget"
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_text(f"#!/bin/sh\necho compiled\nexit {status}\n")
        binary.chmod(0o755)

    def command(self):
        old_home = os.environ["HOME"]
        os.environ["HOME"] = str(self.home)
        try:
            return self.settings.hook_command("", "/no/hooks", "bash-budget")
        finally:
            os.environ["HOME"] = old_home

    def run_hook(self, **env):
        full_env = {"PATH": os.environ["PATH"], "HOME": str(self.home), **env}
        result = subprocess.run(
            ["sh", "-c", self.command()], capture_output=True, text=True, env=full_env
        )
        return result.returncode, result.stdout.strip()

    def test_the_command_has_the_expected_text(self):
        binary = self.home / ".claude/scripts/bin/bash-budget"
        expected = (
            f'[ "${{CTX_GUARD_COMPILED:-}}" != off ] && [ -x {binary} ] && exec {binary}; exit 0'
        )
        assert self.command() == expected

    def test_the_binary_runs(self):
        self.add_binary(0)
        assert self.run_hook() == (0, "compiled")

    def test_the_binary_status_is_passed_on(self):
        self.add_binary(2)
        assert self.run_hook() == (2, "compiled")

    def test_a_missing_binary_exits_quietly(self):
        assert self.run_hook() == (0, "")

    def test_switch_off_exits_quietly(self):
        self.add_binary(0)
        assert self.run_hook(CTX_GUARD_COMPILED="off") == (0, "")

    def test_the_command_is_ours(self):
        hook = {"type": "command", "command": self.command()}
        assert self.settings.is_ours(hook, "/no/hooks")

    def test_the_stop_snapshot_is_wired_compiled_only_without_python(self):
        merged = self.settings.merge_hooks({}, "/no/hooks", "")
        commands = [h["command"] for e in merged["hooks"]["Stop"] for h in e["hooks"]]
        assert len(commands) == 1
        assert "scripts/bin/session-snapshot" in commands[0]
        assert "python" not in commands[0]

    def test_the_stop_snapshot_is_wired_with_python(self):
        merged = self.settings.merge_hooks({}, "/no/hooks", "/usr/bin/python3")
        commands = [h["command"] for e in merged["hooks"]["Stop"] for h in e["hooks"]]
        assert [c for c in commands if c.endswith("/no/hooks/session-snapshot")]

    def test_moving_to_compiled_only_swaps_our_stop_entry_for_the_binary(self):
        with_python = self.settings.merge_hooks({}, "/no/hooks", "/usr/bin/python3")
        merged = self.settings.merge_hooks(with_python, "/no/hooks", "")
        commands = [h["command"] for e in merged["hooks"]["Stop"] for h in e["hooks"]]
        assert len(commands) == 1 and "python" not in commands[0]

    def test_moving_to_compiled_only_keeps_the_users_stop_hook(self):
        users = {"hooks": [{"type": "command", "command": "/bin/stop"}]}
        with_python = self.settings.merge_hooks({"hooks": {"Stop": [users]}}, "/no/hooks", "/p")
        merged = self.settings.merge_hooks(with_python, "/no/hooks", "")
        stop = merged["hooks"]["Stop"]
        assert users in stop and len(stop) == 2

    def test_a_kept_hook_is_neither_wired_nor_removed(self):
        users = {"hooks": [{"type": "command", "command": "/no/hooks/session-snapshot"}]}
        with mock.patch.dict(os.environ, {"CTX_GUARD_KEEP_HOOKS": "session-snapshot"}):
            merged = self.settings.merge_hooks({"hooks": {"Stop": [users]}}, "/no/hooks", "/p")
            assert merged["hooks"]["Stop"] == [users]
            removed = self.settings.remove_hooks(merged, "/no/hooks")
        assert removed["hooks"] == {"Stop": [users]}


class TestConfigJson(unittest.TestCase):
    """install.sh writes config.json without Python, byte for byte as json.dump(indent=2) did."""

    PRESETS = (
        {
            "idle_compact_tokens": 80000,
            "idle_compact_ceiling": 150000,
            "idle_compact_cache_ratio": 0.90,
            "idle_compact_wait": 600,
        },
        {
            "idle_compact_tokens": 40000,
            "idle_compact_ceiling": 80000,
            "idle_compact_cache_ratio": 0.75,
            "idle_compact_wait": 120,
        },
    )

    def shell_output(self, preset):
        args = " ".join(f"{key} {value}" for key, value in preset.items())
        shell = f"{shell_function('config_json')}\nconfig_json {args}\n"
        return subprocess.run(["bash", "-c", shell], capture_output=True, text=True).stdout

    def test_both_presets_match_json_dump(self):
        for preset in self.PRESETS:
            with self.subTest(preset=preset):
                assert self.shell_output(preset) == json.dumps(preset, indent=2)

    def test_the_presets_in_install_sh_are_the_documented_ones(self):
        text = (Path(__file__).parent.parent / "install.sh").read_text()
        for preset in self.PRESETS:
            args = " ".join(f"{key} {value}" for key, value in preset.items())
            with self.subTest(preset=preset):
                assert f"write_config {args} ;;" in text


class TestUpdatePythonChoice(unittest.TestCase):
    """update.sh keeps the interpreter install.sh recorded, and otherwise picks the same way."""

    ROOT = Path(__file__).parent.parent

    def update_block(self):
        text = (self.ROOT / "update.sh").read_text()
        return text[text.index("PYTHON_CANDIDATES=(") : text.index("rewire_settings() {")]

    def choose(self, home, **env):
        script = f'set -euo pipefail\nHOME="{home}"\n' + self.update_block() + "choose_python\n"
        full_env = {"PATH": os.environ["PATH"], **env}
        return subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=full_env)

    def test_recorded_interpreter_wins(self):
        home = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: subprocess.run(["rm", "-r", str(home)]))
        (home / ".claude/context-guard").mkdir(parents=True)
        (home / ".claude/context-guard/python").write_text(sys.executable + "\n")
        assert self.choose(home).stdout.strip() == sys.executable

    def test_missing_record_falls_back_to_a_real_interpreter(self):
        home = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: subprocess.run(["rm", "-r", str(home)]))
        chosen = self.choose(home).stdout.strip()
        assert os.access(chosen, os.X_OK), chosen

    def test_install_and_update_try_the_same_interpreters(self):
        pattern = re.compile(r"^PYTHON_CANDIDATES=\(.*\)$", re.M)
        install = pattern.search((self.ROOT / "install.sh").read_text()).group(0)
        update = pattern.search((self.ROOT / "update.sh").read_text()).group(0)
        assert install == update


class TestPythonVersionFloor(unittest.TestCase):
    """The hooks need Python 3.10+: older candidates are skipped, and on Windows
    the py launcher is the last resort when nothing on PATH is new enough."""

    ROOT = Path(__file__).parent.parent
    FAKE_REAL = shutil.which("true")

    OLD_SHIM = """#!/bin/sh
case "$*" in
  *version_info*) exit 1 ;;
  *) printf '%s\\n' "$FAKE_REAL" ;;
esac
"""

    NEW_SHIM = """#!/bin/sh
case "$*" in
  *version_info*) exit 0 ;;
  *) printf '%s\\n' "$FAKE_REAL" ;;
esac
"""

    def shim_dir(self, candidates, launcher=None):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder, ignore_errors=True)
        for name, age in candidates.items():
            shim = folder / name
            shim.write_text(self.OLD_SHIM if age == "old" else self.NEW_SHIM)
            shim.chmod(0o755)
        if launcher:
            shim = folder / "py"
            shim.write_text(self.OLD_SHIM if launcher == "old" else self.NEW_SHIM)
            shim.chmod(0o755)
        return folder

    def newest_python(self, script, path):
        text = (self.ROOT / script).read_text()
        marker = "resolve_python() {" if script == "install.sh" else "choose_python() {"
        block = text[text.index("PYTHON_CANDIDATES=(") : text.index(marker)]
        run = (
            "set -euo pipefail\n"
            # Pretend to be Windows so the py-launcher fallback is reachable
            # on any runner; mixed_path would only rewrite the fake path anyway.
            + "is_windows() { return 0; }\nmixed_path() { printf '%s\\n' \"$1\"; }\n"
            + block
            + "\nnewest_python\n"
        )
        env = {**os.environ, "PATH": str(path), "FAKE_REAL": self.FAKE_REAL}
        # The child PATH holds only the shims, so resolve bash before the override.
        bash = shutil.which("bash")
        return subprocess.run([bash, "-c", run], capture_output=True, text=True, env=env)

    def test_an_old_python_is_skipped(self):
        for script in ("install.sh", "update.sh"):
            with self.subTest(script=script):
                folder = self.shim_dir({"python3": "old"})
                result = self.newest_python(script, folder)
                assert result.stdout.strip() == ""
                assert result.returncode != 0

    def test_a_new_candidate_wins_over_a_skipped_old_one(self):
        for script in ("install.sh", "update.sh"):
            with self.subTest(script=script):
                folder = self.shim_dir({"python3": "old", "python3.12": "new"})
                result = self.newest_python(script, folder)
                assert result.stdout.strip() == self.FAKE_REAL

    def test_the_py_launcher_is_the_last_resort(self):
        for script in ("install.sh", "update.sh"):
            with self.subTest(script=script):
                folder = self.shim_dir({}, launcher="new")
                result = self.newest_python(script, folder)
                assert result.stdout.strip() == self.FAKE_REAL

    def test_an_old_launcher_finds_nothing(self):
        for script in ("install.sh", "update.sh"):
            with self.subTest(script=script):
                folder = self.shim_dir({}, launcher="old")
                result = self.newest_python(script, folder)
                assert result.stdout.strip() == ""


FOREIGN_STATUS = {"type": "command", "command": "/usr/local/bin/ctx-status"}


def user_prompt_commands(settings):
    return [h["command"] for e in settings["hooks"]["UserPromptSubmit"] for h in e["hooks"]]


class TestForeignSameNamedHook(unittest.TestCase):
    def foreign_settings(self):
        return {"hooks": {"UserPromptSubmit": [{"hooks": [dict(FOREIGN_STATUS)]}]}}

    def test_merge_keeps_a_users_own_ctx_status_hook(self):
        settings = merged(self.foreign_settings())
        assert FOREIGN_STATUS["command"] in user_prompt_commands(settings)

    def test_merge_still_adds_our_ctx_status_next_to_it(self):
        commands = user_prompt_commands(merged(self.foreign_settings()))
        assert any(c.endswith("/h/ctx-status") for c in commands)

    def test_remove_keeps_a_users_own_ctx_status_hook(self):
        result = TestUninstallSettings().run_uninstall_removal(self.foreign_settings())
        assert user_prompt_commands(result) == [FOREIGN_STATUS["command"]]

    def test_remove_recognises_the_guarded_command_from_any_hooks_dir(self):
        settings = merged_with("/anywhere/hooks")
        result = TestUninstallSettings().run_uninstall_removal(settings)
        assert "hooks" not in result

    def test_remove_keeps_a_users_wrapper_that_execs_something_else_first(self):
        entry = {
            "type": "command",
            "command": "[ -f /opt/me/ctxwarn ] || exit 0; exec /opt/me/ctxwarn --x /opt/me/ctxwarn",
        }
        settings = {"hooks": {"UserPromptSubmit": [{"hooks": [entry]}]}}
        result = TestUninstallSettings().run_uninstall_removal(settings)
        assert user_prompt_commands(result) == [entry["command"]]

    def test_remove_keeps_a_users_own_guarded_wrapper(self):
        entry = {
            "type": "command",
            "command": "[ -f /usr/local/bin/ctxwarn ] || exit 0; /usr/local/bin/ctxwarn",
        }
        settings = {"hooks": {"UserPromptSubmit": [{"hooks": [entry]}]}}
        result = TestUninstallSettings().run_uninstall_removal(settings)
        assert user_prompt_commands(result) == [entry["command"]]

    def test_remove_recognises_a_brew_libexec_entry(self):
        brew = "/opt/homebrew/Cellar/claude-ctx-guard/1.0/libexec/hooks/ctxwarn"
        entry = {"type": "command", "command": f"python3 {brew}"}
        result = TestUninstallSettings().run_uninstall_removal(
            {"hooks": {"UserPromptSubmit": [{"hooks": [entry]}]}}
        )
        assert "hooks" not in result

    def test_remove_with_a_hooks_dir_argument_recognises_that_dir(self):
        home = tempfile.mkdtemp()
        path = Path(home) / "settings.json"
        entry = {"type": "command", "command": "python3 /custom/place/ctxwarn"}
        path.write_text(json.dumps({"hooks": {"UserPromptSubmit": [{"hooks": [entry]}]}}))
        subprocess.run(
            [sys.executable, str(SETTINGS_SCRIPT), "--remove", str(path), "/custom/place"],
            check=True,
        )
        assert "hooks" not in json.loads(path.read_text())

    def test_remove_leaves_a_backup_of_settings(self):
        home = tempfile.mkdtemp()
        path = Path(home) / "settings.json"
        original = json.dumps(merged_with("/h"))
        path.write_text(original)
        subprocess.run([sys.executable, str(SETTINGS_SCRIPT), "--remove", str(path)], check=True)
        backups = list(Path(home).glob("settings.json.bak.*"))
        assert [b.read_text() for b in backups] == [original]


def uninstall_functions(names):
    return "\n".join(shell_function(name) for name in names)


def install_assignment(name):
    return re.search(rf"^{name}=.*$", INSTALL_SH.read_text(), re.M).group(0)


OWNERSHIP_FUNCTIONS = (
    "file_sha",
    "manifest_sha",
    "record_hook",
    "matches_manifest",
    "matches_clone",
    "links_into_brew_hooks",
    "hook_is_ours",
    "manifest_present",
    "legacy_install_wired",
    "detect_legacy_install",
    "hook_is_replaceable",
    "remove_owned_file",
)

HOOK_LIST_FUNCTIONS = (
    "hook_list_file",
    "add_listed_name",
    "load_hook_lists",
    "listed_names",
    "manifest_names",
    "owned_names",
    "owned_modules",
    "owned_scripts",
    "remove_hook_caches",
)


class UninstallSandbox(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.hooks = self.home / ".claude" / "scripts" / "hooks"
        self.state = self.home / ".claude" / "context-guard"
        self.hooks.mkdir(parents=True)
        self.state.mkdir(parents=True)
        self.clone = self.home / "clone"
        (self.clone / "hooks").mkdir(parents=True)

    def run_bash(self, functions, calls, purge="false"):
        script = "\n".join(
            [
                "set -euo pipefail",
                'ok() { echo "OK $*"; }',
                'warn() { echo "WARN $*"; }',
                'info() { echo "INFO $*"; }',
                f'HOME="{self.home}"',
                f'HOOKS_DIR="{self.hooks}"',
                f'STATE_DIR="{self.state}"',
                f'HOOK_MANIFEST="{self.state}/installed-hooks.sha256"',
                f'CLONE_DIR="{self.clone}"',
                f"PURGE={purge}",
                f'SETTINGS_FILE="{self.home}/settings.json"',
                "LEGACY_WIRED=false",
                "CORE_HOOKS=(" + " ".join(LEGACY_HOOKS) + ")",
                "SHARED_MODULES=()",
                "HOOK_TOOLS=()",
                install_assignment("SMART_COMPACT_LINE"),
                uninstall_functions(functions),
                calls,
            ]
        )
        return subprocess.run(
            ["bash", "-c", script],
            check=True,
            capture_output=True,
            text=True,
            env={**os.environ, "HOME": str(self.home)},
        ).stdout

    def record(self, name):
        self.run_bash(OWNERSHIP_FUNCTIONS, f"record_hook {name}")

    def use_real_hook_list(self):
        (self.clone / "scripts").mkdir(exist_ok=True)
        shutil.copy(ROOT / "scripts" / "hooks.list", self.clone / "scripts" / "hooks.list")


class TestUninstallOwnership(UninstallSandbox):
    def remove(self, name):
        return self.run_bash(OWNERSHIP_FUNCTIONS, f"remove_owned_file {name}")

    def test_a_users_own_same_named_hook_survives_with_a_warning(self):
        mine = self.hooks / "context-guard"
        mine.write_text("my own hook\n")
        out = self.remove("context-guard")
        assert mine.read_text() == "my own hook\n"
        assert "WARN" in out

    def test_a_hook_recorded_at_install_time_is_removed(self):
        ours = self.hooks / "ctxwarn"
        ours.write_text("our hook\n")
        self.record("ctxwarn")
        self.remove("ctxwarn")
        assert not ours.exists()

    def test_a_recorded_hook_the_user_changed_is_kept(self):
        edited = self.hooks / "ctxwarn"
        edited.write_text("our hook\n")
        self.record("ctxwarn")
        edited.write_text("our hook, edited\n")
        self.remove("ctxwarn")
        assert edited.exists()

    def test_a_legacy_hook_identical_to_the_repo_copy_is_removed(self):
        (self.clone / "hooks" / "bash-budget").write_text("repo copy\n")
        legacy = self.hooks / "bash-budget"
        legacy.write_text("repo copy\n")
        self.remove("bash-budget")
        assert not legacy.exists()

    def test_shared_files_get_the_same_check(self):
        mine = self.hooks / "ctx_guard_log.py"
        mine.write_text("mine\n")
        self.use_real_hook_list()
        self.run_bash(
            OWNERSHIP_FUNCTIONS + HOOK_LIST_FUNCTIONS + ("remove_shared_files",),
            "load_hook_lists\nremove_shared_files",
        )
        assert mine.exists()

    def test_a_recorded_module_is_removed_even_when_the_list_is_missing(self):
        ours = self.hooks / "ctx_guard_log.py"
        ours.write_text("ours\n")
        self.record("ctx_guard_log.py")
        self.run_bash(
            OWNERSHIP_FUNCTIONS + HOOK_LIST_FUNCTIONS + ("remove_shared_files",),
            "CORE_HOOKS=()\nremove_shared_files",
        )
        assert not ours.exists()

    def test_hook_scripts_loop_only_removes_recorded_files(self):
        (self.hooks / "idle-compact").write_text("ours\n")
        (self.hooks / "context-base").write_text("users\n")
        self.record("idle-compact")
        self.use_real_hook_list()
        self.run_bash(
            OWNERSHIP_FUNCTIONS + HOOK_LIST_FUNCTIONS + ("remove_hook_scripts",),
            "load_hook_lists\nremove_hook_scripts",
        )
        assert not (self.hooks / "idle-compact").exists()
        assert (self.hooks / "context-base").exists()


def clone_git(clone, *args):
    env = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}
    command = ["git", "-c", "user.name=t", "-c", "user.email=t@t", *args]
    subprocess.run(command, cwd=clone, env=env, check=True, capture_output=True)


SKILL_FUNCTIONS = (
    "file_sha",
    "backup_file",
    "skill_recorded_sha",
    "skill_links_into_brew",
    "skill_matches_record",
    "shipped_skill_list",
    "skill_sha_was_shipped",
    "skill_blob_in_clone_history",
    "skill_matches_shipped_version",
    "skill_is_ours",
    "record_skill",
    "newest_skill_backup",
    "restore_skill_backup",
    "remove_skill",
    "skill_needs_backup",
    "install_skill",
)


class TestSkillOwnership(UninstallSandbox):
    def setUp(self):
        super().setUp()
        self.skill = self.home / ".claude" / "skills" / "ctxGuard" / "SKILL.md"
        shipped = self.clone / "skills" / "ctxGuard"
        shipped.mkdir(parents=True)
        (shipped / "SKILL.md").write_text("shipped skill\n")

    def run_skill(self, calls):
        return self.run_bash(
            SKILL_FUNCTIONS,
            "\n".join(
                [
                    'info() { :; }; fail() { echo "FAIL $*"; exit 1; }',
                    f'SKILL_DIR="{self.skill.parent}"',
                    f'SKILL_MANIFEST="{self.state}/installed-skill.sha256"',
                    calls,
                ]
            ),
        )

    def users_skill(self, text="my own skill\n"):
        self.skill.parent.mkdir(parents=True)
        self.skill.write_text(text)

    def skill_backups(self):
        return [p.read_text() for p in self.skill.parent.glob("SKILL.md.bak.*")]

    def test_install_backs_up_a_users_skill_before_replacing_it(self):
        self.users_skill()
        out = self.run_skill("install_skill")
        assert self.skill.read_text() == "shipped skill\n"
        assert self.skill_backups() == ["my own skill\n"]
        assert "WARN" in out

    def test_reinstall_over_our_own_copy_makes_no_backup(self):
        self.run_skill("install_skill")
        self.run_skill("install_skill")
        assert self.skill_backups() == []

    def test_uninstall_removes_our_copy_and_its_empty_folder(self):
        self.run_skill("install_skill")
        self.run_skill("remove_skill")
        assert not self.skill.parent.exists()

    def test_uninstall_puts_back_the_skill_that_was_there_before(self):
        self.users_skill()
        self.run_skill("install_skill")
        self.run_skill("remove_skill")
        assert self.skill.read_text() == "my own skill\n"
        assert self.skill_backups() == []

    def test_uninstall_keeps_a_copy_the_user_edited(self):
        self.run_skill("install_skill")
        self.skill.write_text("shipped skill, edited\n")
        out = self.run_skill("remove_skill")
        assert self.skill.read_text() == "shipped skill, edited\n"
        assert "WARN" in out

    def test_uninstall_keeps_a_skill_we_never_installed(self):
        self.users_skill()
        self.run_skill("remove_skill")
        assert self.skill.read_text() == "my own skill\n"

    def list_as_shipped(self, text):
        listed = self.clone / "scripts" / "shipped-skills.sha256"
        listed.parent.mkdir(exist_ok=True)
        digest = hashlib.sha256(text.encode()).hexdigest()
        listed.write_text(f"# shipped versions\n{digest}  v0.1.0\n")

    def commit_as_shipped(self, text):
        skill = self.clone / "skills" / "ctxGuard" / "SKILL.md"
        current = skill.read_text()
        for content in (text, current):
            skill.write_text(content)
            clone_git(self.clone, "add", "-A")
            clone_git(self.clone, "commit", "-q", "-m", "skill")

    def test_install_replaces_an_unrecorded_older_release_without_a_backup(self):
        self.list_as_shipped("old shipped skill\n")
        self.users_skill("old shipped skill\n")
        self.run_skill("install_skill")
        assert self.skill.read_text() == "shipped skill\n"
        assert self.skill_backups() == []

    def test_uninstall_removes_an_unrecorded_older_release(self):
        self.list_as_shipped("old shipped skill\n")
        self.users_skill("old shipped skill\n")
        self.run_skill("remove_skill")
        assert not self.skill.exists()

    def test_a_skill_found_in_the_clone_history_is_ours(self):
        clone_git(self.clone, "init", "-q")
        self.commit_as_shipped("old shipped skill\n")
        self.users_skill("old shipped skill\n")
        self.run_skill("install_skill")
        assert self.skill.read_text() == "shipped skill\n"
        assert self.skill_backups() == []

    def test_a_users_skill_is_not_ours_even_with_a_shipped_list(self):
        self.list_as_shipped("old shipped skill\n")
        self.users_skill()
        self.run_skill("remove_skill")
        assert self.skill.read_text() == "my own skill\n"

    def test_uninstall_removes_a_link_into_the_homebrew_keg(self):
        keg = self.home / "Cellar" / "claude-ctx-guard" / "1.0" / "libexec" / "skills" / "ctxGuard"
        keg.mkdir(parents=True)
        (keg / "SKILL.md").write_text("brew skill\n")
        self.skill.parent.mkdir(parents=True)
        self.skill.symlink_to(keg / "SKILL.md")
        self.run_skill("remove_skill")
        assert not self.skill.is_symlink()
        assert (keg / "SKILL.md").exists()


CREATED_DIR_FUNCTIONS = (
    "record_created_dir",
    "record_created_dirs",
    "created_dirs_deepest_first",
    "remove_created_dir",
    "remove_created_dirs",
)


class TestCreatedDirs(UninstallSandbox):
    def setUp(self):
        super().setUp()
        self.hooks.rmdir()
        self.hooks.parent.rmdir()

    def run_dirs(self, calls):
        return self.run_bash(
            CREATED_DIR_FUNCTIONS,
            "\n".join(
                [
                    f'BIN_DIR="{self.hooks.parent}/bin"',
                    f'SKILL_DIR="{self.home}/.claude/skills/ctxGuard"',
                    f'CREATED_DIRS_FILE="{self.state}/created-dirs"',
                    calls,
                ]
            ),
        )

    def test_empty_dirs_we_created_are_removed(self):
        self.run_dirs('record_created_dirs\nmkdir -p "$HOOKS_DIR" "$BIN_DIR"')
        self.run_dirs("remove_created_dirs")
        assert not (self.home / ".claude" / "scripts").exists()
        assert (self.home / ".claude").is_dir()

    def test_a_dir_that_was_there_before_is_kept_even_when_empty(self):
        self.hooks.mkdir(parents=True)
        self.run_dirs('record_created_dirs\nmkdir -p "$BIN_DIR"')
        self.run_dirs("remove_created_dirs")
        assert self.hooks.is_dir()
        assert not (self.hooks.parent / "bin").exists()

    def test_a_dir_with_the_users_files_is_kept(self):
        self.run_dirs('record_created_dirs\nmkdir -p "$HOOKS_DIR"')
        (self.hooks / "my-hook").write_text("mine\n")
        self.run_dirs("remove_created_dirs")
        assert (self.hooks / "my-hook").exists()

    def test_a_recorded_path_outside_the_claude_folder_is_ignored(self):
        outside = self.home / "elsewhere"
        outside.mkdir()
        (self.state / "created-dirs").write_text(f"{outside}\n")
        self.run_dirs("remove_created_dirs")
        assert outside.is_dir()


VERIFY_FUNCTIONS = (
    "verify_failed",
    "check_hooks_executable",
    "check_state_dirs",
    "run_suite_without_installer_settings",
    "run_test_suite",
    "verify_install",
)


class TestVerifyCounting(UninstallSandbox):
    def run_verify(self, verify_only="false"):
        script_calls = "\n".join(
            [
                'info() { :; }; fail() { echo "FAIL $*"; exit 1; }',
                "RED=; NC=",
                "is_windows() { return 1; }",
                "COMPILED_ONLY=false",
                f"VERIFY_ONLY={verify_only}",
                f'SIGNALS_DIR="{self.state}/signals"',
                'PYTHON_BIN="echo"',
                "check_hook_syntax() { :; }",
                "check_settings_wired() { :; }",
                "run_hook_checks() { :; }",
                "CORE_HOOKS=(ctxwarn idle-compact)",
                "verify_install",
            ]
        )
        script = "\n".join(
            [
                "set -euo pipefail",
                'ok() { echo "OK $*"; }',
                'warn() { echo "WARN $*"; }',
                f'HOME="{self.home}"',
                f'HOOKS_DIR="{self.hooks}"',
                f'STATE_DIR="{self.state}"',
                f'CLONE_DIR="{self.clone}"',
                uninstall_functions(VERIFY_FUNCTIONS),
                script_calls,
            ]
        )
        return subprocess.run(["bash", "-c", script], capture_output=True, text=True)

    def ship(self, *names):
        for name in names:
            (self.clone / "hooks" / name).write_text("#!/bin/sh\n")
            target = self.hooks / name
            target.write_text("#!/bin/sh\n")
            target.chmod(0o755)

    def test_every_failed_check_is_counted_and_the_run_fails(self):
        self.ship("ctxwarn", "idle-compact")
        (self.hooks / "ctxwarn").chmod(0o644)
        (self.hooks / "idle-compact").chmod(0o644)
        result = self.run_verify()
        assert result.returncode == 1
        assert "FAIL 3 verification check(s) failed" in result.stdout

    def test_a_hook_this_release_does_not_ship_is_not_checked(self):
        self.ship("ctxwarn")
        (self.state / "signals").mkdir()
        result = self.run_verify()
        assert result.returncode == 0, result.stdout
        assert "Installation verified successfully" in result.stdout

    def test_install_does_not_run_the_test_suite(self):
        self.ship("ctxwarn")
        (self.state / "signals").mkdir()
        (self.clone / "tests").mkdir()
        assert "All tests passed" not in self.run_verify().stdout

    def test_verify_runs_the_test_suite(self):
        self.ship("ctxwarn")
        (self.state / "signals").mkdir()
        (self.clone / "tests").mkdir()
        result = self.run_verify(verify_only="true")
        assert result.returncode == 0, result.stdout
        assert "All tests passed" in result.stdout


STATE_FUNCTIONS = ("state_dir_is_safe_to_move", "note_recall_index", "retire_state_dir")


class TestUninstallStateDir(UninstallSandbox):
    def retire(self, purge="false"):
        return self.run_bash(STATE_FUNCTIONS, "retire_state_dir", purge)

    def moved_copies(self):
        return list(self.state.parent.glob("context-guard.removed-*"))

    def test_state_is_moved_aside_not_deleted(self):
        (self.state / "config.json").write_text("{}")
        out = self.retire()
        assert not self.state.exists()
        assert [(m / "config.json").read_text() for m in self.moved_copies()] == ["{}"]
        assert str(self.moved_copies()[0]) in out

    def test_the_recall_index_is_named_when_it_is_kept(self):
        (self.state / "recall.db").write_text("")
        out = self.retire()
        assert "recall.db" in out
        assert str(self.moved_copies()[0]) in out

    def test_nothing_is_said_about_recall_without_an_index(self):
        (self.state / "config.json").write_text("{}")
        assert "recall.db" not in self.retire()

    def test_purge_does_not_mention_the_recall_index(self):
        (self.state / "recall.db").write_text("")
        assert "recall.db" not in self.retire(purge="true")

    def test_purge_deletes_the_state(self):
        (self.state / "config.json").write_text("{}")
        self.retire(purge="true")
        assert not self.state.exists()
        assert self.moved_copies() == []

    def test_a_state_dir_that_is_the_home_folder_is_left_alone(self):
        marker = self.home / "keep.txt"
        marker.write_text("x")
        script_state = self.run_bash(
            STATE_FUNCTIONS, f'STATE_DIR="{self.home}"\nretire_state_dir', "true"
        )
        assert marker.exists()
        assert "WARN" in script_state

    def test_an_empty_state_dir_variable_deletes_nothing(self):
        marker = self.home / "keep.txt"
        marker.write_text("x")
        self.run_bash(STATE_FUNCTIONS, 'STATE_DIR=""\nretire_state_dir', "true")
        assert marker.exists()


RC_FUNCTIONS = ("backup_file", "clean_rc_file")


class TestUninstallShellProfile(UninstallSandbox):
    def clean(self, text):
        rc = self.home / ".zshrc"
        rc.write_text(text)
        self.run_bash(RC_FUNCTIONS, f'clean_rc_file "{rc}"')
        return rc

    def test_the_export_is_removed_and_other_lines_are_kept(self):
        rc = self.clean(
            'export PATH="$HOME/bin:$PATH"\nexport SMART_COMPACT=observe\n'
            "# SMART_COMPACT was a smart score idea\nalias ll='ls -l'\n"
        )
        assert rc.read_text() == (
            "export PATH=\"$HOME/bin:$PATH\"\n# SMART_COMPACT was a smart score idea\nalias ll='ls -l'\n"
        )

    def test_lines_we_never_wrote_are_kept(self):
        text = (
            "SMART_COMPACT=on\nexport SMART_COMPACT=1\n"
            "export SMART_COMPACT_NOTES=keepme\nexport SMART_COMPACT=observe # mine\n"
        )
        assert self.clean(text).read_text() == text

    def test_our_line_with_extra_spaces_is_removed(self):
        rc = self.clean("  export  SMART_COMPACT=observe  \nkeep=1\n")
        assert rc.read_text() == "keep=1\n"

    def test_a_line_that_only_mentions_the_name_is_kept(self):
        text = 'echo "SMART_COMPACT is gone"\n'
        assert self.clean(text).read_text() == text

    def test_the_rc_file_is_backed_up_before_it_is_edited(self):
        original = "export SMART_COMPACT=observe\nkeep=1\n"
        self.clean(original)
        backups = list(self.home.glob(".zshrc.bak.*"))
        assert [b.read_text() for b in backups] == [original]

    def test_a_file_without_the_variable_gets_no_backup(self):
        self.clean("keep=1\n")
        assert list(self.home.glob(".zshrc.bak.*")) == []

    def test_install_script_never_uses_bsd_only_sed_in_place(self):
        assert "sed -i" not in INSTALL_SH.read_text()


UPDATE_SH = ROOT / "update.sh"
UPDATE_FUNCTIONS = (
    "file_sha",
    "manifest_sha",
    "record_hook",
    "matches_manifest",
    "manifest_present",
    "in_manifest",
    "legacy_install_wired",
    "detect_legacy_install",
    "links_into_brew_hooks",
    "skip_brew_hook",
    "hook_may_be_replaced",
    "record_when_current",
    "skip_foreign_hook",
    "install_core_hook",
    "sync_core_hook",
)


class UpdateHarness(UninstallSandbox):
    def update_function(self, name):
        text = UPDATE_SH.read_text()
        return re.search(rf"^{name}\(\) \{{.*?^\}}", text, re.S | re.M).group(0)

    def run_update(self, *hooks):
        script = "\n".join(
            [
                "set -euo pipefail",
                "ok() { echo OK; }",
                "warn() { echo WARN $*; }",
                "info() { :; }",
                f'HOOKS_DIR="{self.hooks}"',
                f'STATE_DIR="{self.state}"',
                f'HOOK_MANIFEST="{self.state}/installed-hooks.sha256"',
                f'SETTINGS_FILE="{self.home}/settings.json"',
                f'CLONE_DIR="{self.clone}"',
                "CHECK_ONLY=false; DRY_RUN=false; OUTDATED=0; UPDATED=0; NEW=0; LEGACY_WIRED=false",
                "HOOK_NAMES=(" + " ".join(LEGACY_HOOKS) + ")",
                *[self.update_function(name) for name in UPDATE_FUNCTIONS],
                "detect_legacy_install",
                *[f"sync_core_hook {hook}" for hook in hooks],
            ]
        )
        return subprocess.run(
            ["bash", "-c", script], check=True, capture_output=True, text=True
        ).stdout

    def record_matches(self, name):
        manifest = (self.state / "installed-hooks.sha256").read_text().split()
        return name in manifest


class TestUpdateKeepsForeignHooks(UpdateHarness):
    def test_a_users_own_hook_is_not_overwritten(self):
        (self.clone / "hooks" / "context-guard").write_text("new repo copy\n")
        mine = self.hooks / "context-guard"
        mine.write_text("my own hook\n")
        out = self.run_update("context-guard")
        assert mine.read_text() == "my own hook\n"
        assert "not ours" in out

    def test_a_recorded_outdated_hook_is_updated_and_stays_recorded(self):
        (self.clone / "hooks" / "context-guard").write_text("new repo copy\n")
        ours = self.hooks / "context-guard"
        ours.write_text("old ours\n")
        self.record("context-guard")
        self.run_update("context-guard")
        assert ours.read_text() == "new repo copy\n"
        assert self.record_matches("context-guard")

    def test_a_legacy_hook_wired_in_settings_is_adopted_and_updated(self):
        (self.clone / "hooks" / "context-guard").write_text("new repo copy\n")
        legacy = self.hooks / "context-guard"
        legacy.write_text("old ours\n")
        (self.home / "settings.json").write_text(f'{{"command": "python3 {legacy}"}}')
        self.run_update("context-guard")
        assert legacy.read_text() == "new repo copy\n"


UPDATE_SKILL_FUNCTIONS = (
    "file_sha",
    "will_write",
    "skill_recorded_sha",
    "record_skill",
    "skill_sha_was_shipped",
    "skill_blob_in_clone_history",
    "skill_is_a_shipped_copy",
    "skill_left_alone",
    "sync_skill",
)


class TestUpdateSkillRefresh(UpdateHarness):
    def setUp(self):
        super().setUp()
        self.skill = self.home / ".claude" / "skills" / "ctxGuard" / "SKILL.md"
        self.skill.parent.mkdir(parents=True)
        shipped = self.clone / "skills" / "ctxGuard"
        shipped.mkdir(parents=True)
        (shipped / "SKILL.md").write_text("new skill\n")

    def sync(self):
        script = "\n".join(
            [
                "set -euo pipefail",
                'ok() { echo "OK $*"; }',
                'warn() { echo "WARN $*"; }',
                f'CLONE_DIR="{self.clone}"',
                f'SKILL_DIR="{self.skill.parent}"',
                f'SKILL_MANIFEST="{self.state}/installed-skill.sha256"',
                "CHECK_ONLY=false; DRY_RUN=false; OUTDATED=0; UPDATED=0",
                *[self.update_function(name) for name in UPDATE_SKILL_FUNCTIONS],
                "sync_skill",
            ]
        )
        return subprocess.run(
            ["bash", "-c", script], check=True, capture_output=True, text=True
        ).stdout

    def install_old_skill(self):
        self.skill.write_text("old skill\n")
        digest = hashlib.sha256(b"old skill\n").hexdigest()
        (self.state / "installed-skill.sha256").write_text(f"{digest}  SKILL.md\n")

    def test_a_skill_we_installed_is_refreshed_and_recorded(self):
        self.install_old_skill()
        self.sync()
        assert self.skill.read_text() == "new skill\n"
        digest = hashlib.sha256(b"new skill\n").hexdigest()
        assert (self.state / "installed-skill.sha256").read_text().split()[0] == digest

    def test_a_skill_with_no_install_record_is_left_alone(self):
        self.skill.write_text("my own skill\n")
        out = self.sync()
        assert self.skill.read_text() == "my own skill\n"
        assert "not ours" in out

    def test_an_unrecorded_copy_of_an_older_release_is_refreshed(self):
        listed = self.clone / "scripts" / "shipped-skills.sha256"
        listed.parent.mkdir(exist_ok=True)
        listed.write_text(hashlib.sha256(b"old skill\n").hexdigest() + "  v0.1.0\n")
        self.skill.write_text("old skill\n")
        self.sync()
        assert self.skill.read_text() == "new skill\n"

    def test_an_unrecorded_copy_found_in_the_clone_history_is_refreshed(self):
        shipped = self.clone / "skills" / "ctxGuard" / "SKILL.md"
        clone_git(self.clone, "init", "-q")
        for content in ("old skill\n", "new skill\n"):
            shipped.write_text(content)
            clone_git(self.clone, "add", "-A")
            clone_git(self.clone, "commit", "-q", "-m", "skill")
        self.skill.write_text("old skill\n")
        self.sync()
        assert self.skill.read_text() == "new skill\n"

    def test_a_skill_the_user_edited_is_left_alone_with_a_warning(self):
        self.install_old_skill()
        self.skill.write_text("old skill, edited\n")
        out = self.sync()
        assert self.skill.read_text() == "old skill, edited\n"
        assert "WARN" in out

    def test_a_skill_the_user_deleted_is_not_brought_back(self):
        self.install_old_skill()
        self.skill.unlink()
        self.sync()
        assert not self.skill.exists()


class TestUpdateArguments(unittest.TestCase):
    def test_an_unknown_flag_gets_a_warning(self):
        home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, home, True)
        tools = home / "tools"
        tools.mkdir()
        (tools / "git").write_text("#!/bin/sh\nexit 1\n")
        (tools / "git").chmod(0o755)
        result = subprocess.run(
            ["bash", str(UPDATE_SH), "--chek"],
            capture_output=True,
            text=True,
            env={**os.environ, "HOME": str(home), "PATH": f"{tools}:{os.environ['PATH']}"},
        )
        assert "Unknown argument: --chek" in result.stdout


LEGACY_HOOKS = (
    "context-guard",
    "ctxwarn",
    "idle-compact",
    "bash-budget",
    "output-budget",
    "claude-ctx-guard-config",
)


class LegacyHarness(UpdateHarness):
    def make_legacy_install(self, names=LEGACY_HOOKS):
        for name in names:
            (self.clone / "hooks" / name).write_text(f"new {name}\n")
            (self.hooks / name).write_text(f"old {name}\n")
        (self.home / "settings.json").write_text(
            f'{{"command": "python3 {self.hooks}/context-guard"}}'
        )

    def manifest_names(self):
        manifest = self.state / "installed-hooks.sha256"
        return [line.split()[1] for line in manifest.read_text().splitlines()]

    def run_install_hooks(self, modules):
        wanted = (
            "file_sha manifest_sha record_hook matches_manifest matches_clone links_into_brew_hooks "
            "hook_is_ours manifest_present legacy_install_wired detect_legacy_install "
            "hook_is_replaceable backup_file place_hook_file "
            "install_hook_file install_listed_files install_hooks"
        ).split()
        script = "\n".join(
            [
                "set -euo pipefail",
                "ok() { :; }; info() { :; }; warn() { echo WARN $*; }",
                'fail() { echo "FAIL $*"; exit 1; }',
                "install_bin_scripts() { :; }",
                f'HOOKS_DIR="{self.hooks}"',
                f'STATE_DIR="{self.state}"',
                f'HOOK_MANIFEST="{self.state}/installed-hooks.sha256"',
                f'SETTINGS_FILE="{self.home}/settings.json"',
                f'CLONE_DIR="{self.clone}"',
                "LEGACY_WIRED=false",
                "CORE_HOOKS=(" + " ".join(LEGACY_HOOKS[:-1]) + ")",
                "SHARED_MODULES=(" + " ".join(modules) + ")",
                "HOOK_TOOLS=(" + LEGACY_HOOKS[-1] + ")",
                *[shell_function(name) for name in wanted],
                "detect_legacy_install",
                "install_hooks",
            ]
        )
        return subprocess.run(
            ["bash", "-c", script], check=True, capture_output=True, text=True
        ).stdout

    def backups_of(self, name):
        return [p.read_text() for p in self.hooks.glob(f"{name}.bak.*")]


class TestLegacyUpgradeAndUninstall(LegacyHarness):
    def test_update_replaces_every_hook_of_a_pre_manifest_install(self):
        self.make_legacy_install()
        self.run_update(*LEGACY_HOOKS)
        assert [(self.hooks / n).read_text() for n in LEGACY_HOOKS] == [
            f"new {n}\n" for n in LEGACY_HOOKS
        ]
        assert sorted(self.manifest_names()) == sorted(LEGACY_HOOKS)

    def test_install_replaces_every_hook_of_a_pre_manifest_install(self):
        self.make_legacy_install()
        modules = ("ctx_guard_config.py", "ctx_guard_settings.py")
        for name in modules:
            (self.clone / "hooks" / name).write_text(f"new {name}\n")
            (self.hooks / name).write_text(f"old {name}\n")
        self.run_install_hooks(modules)
        names = LEGACY_HOOKS + modules
        assert [(self.hooks / n).read_text() for n in names] == [f"new {n}\n" for n in names]
        assert sorted(self.manifest_names()) == sorted(names)

    def test_uninstall_removes_hooks_of_a_pre_manifest_install_that_differ_from_the_repo(self):
        self.make_legacy_install()
        self.run_bash(OWNERSHIP_FUNCTIONS, "detect_legacy_install\nremove_owned_file ctxwarn")
        assert not (self.hooks / "ctxwarn").exists()

    def test_uninstall_keeps_a_foreign_hook_when_settings_do_not_wire_ours(self):
        (self.hooks / "ctxwarn").write_text("mine\n")
        self.run_bash(OWNERSHIP_FUNCTIONS, "detect_legacy_install\nremove_owned_file ctxwarn")
        assert (self.hooks / "ctxwarn").exists()

    def test_update_records_the_config_tool(self):
        self.make_legacy_install(("claude-ctx-guard-config", "context-guard"))
        self.run_update("claude-ctx-guard-config")
        assert "claude-ctx-guard-config" in self.manifest_names()


class TestBrewLinksAndPartialManifest(LegacyHarness):
    def make_brew_link(self, name, text="brew copy\n"):
        cellar = self.home / "Cellar" / "claude-ctx-guard" / "1.0" / "libexec" / "hooks"
        cellar.mkdir(parents=True, exist_ok=True)
        (cellar / name).write_text(text)
        (self.hooks / name).symlink_to(cellar / name)
        return cellar / name

    def write_manifest(self, names):
        self.state.mkdir(parents=True, exist_ok=True)
        lines = [f"{'0' * 64}  {name}" for name in names]
        (self.state / "installed-hooks.sha256").write_text("\n".join(lines) + "\n")

    def test_update_leaves_a_brew_link_and_its_cellar_file_alone(self):
        (self.clone / "hooks" / "ctxwarn").write_text("new ctxwarn\n")
        cellar_file = self.make_brew_link("ctxwarn")
        self.write_manifest(LEGACY_HOOKS)
        output = self.run_update("ctxwarn")
        assert (self.hooks / "ctxwarn").is_symlink()
        assert cellar_file.read_text() == "brew copy\n"
        assert "WARN" not in output

    def test_uninstall_removes_a_brew_link_but_not_the_cellar_file(self):
        cellar_file = self.make_brew_link("ctxwarn")
        self.write_manifest(LEGACY_HOOKS)
        self.run_bash(OWNERSHIP_FUNCTIONS, "detect_legacy_install\nremove_owned_file ctxwarn")
        assert not (self.hooks / "ctxwarn").is_symlink()
        assert cellar_file.read_text() == "brew copy\n"

    def test_update_leaves_hooks_missing_from_the_manifest_alone(self):
        self.make_legacy_install()
        self.write_manifest(["ctx_guard_config.py"])
        output = self.run_update(*LEGACY_HOOKS)
        assert [(self.hooks / n).read_text() for n in LEGACY_HOOKS] == [
            f"old {n}\n" for n in LEGACY_HOOKS
        ]
        assert [self.backups_of(n) for n in LEGACY_HOOKS] == [[] for _ in LEGACY_HOOKS]
        assert "not ours; left as is" in output

    def test_update_replaces_an_unchanged_recorded_hook_and_keeps_an_edited_one(self):
        self.make_legacy_install(("context-guard", "ctxwarn"))
        self.record("context-guard")
        self.record("ctxwarn")
        (self.hooks / "ctxwarn").write_text("my edit\n")
        output = self.run_update("context-guard", "ctxwarn")
        assert (self.hooks / "ctxwarn").read_text() == "my edit\n"
        assert (self.hooks / "context-guard").read_text() == "new context-guard\n"
        assert "was changed since it was installed" in output

    def test_install_leaves_a_file_missing_from_the_manifest_alone(self):
        self.make_legacy_install()
        self.write_manifest(LEGACY_HOOKS)
        module = "ctx_guard_transcript.py"
        (self.clone / "hooks" / module).write_text("new transcript\n")
        (self.hooks / module).write_text("someone else's\n")
        output = self.run_install_hooks((module,))
        assert (self.hooks / module).read_text() == "someone else's\n"
        assert self.backups_of(module) == []
        assert "not ours; left as is" in output

    def test_a_fresh_install_leaves_the_users_own_hook_alone(self):
        (self.clone / "hooks" / "ctxwarn").write_text("new ctxwarn\n")
        (self.clone / "hooks" / "context-guard").write_text("new context-guard\n")
        (self.hooks / "ctxwarn").write_text("my own ctxwarn\n")
        self.run_install_hooks(())
        assert (self.hooks / "ctxwarn").read_text() == "my own ctxwarn\n"
        assert (self.hooks / "context-guard").read_text() == "new context-guard\n"
        assert self.backups_of("ctxwarn") == []

    def test_install_skips_a_listed_module_the_release_does_not_ship(self):
        self.make_legacy_install()
        self.run_install_hooks(("ctx_guard_transcript.py",))
        assert not (self.hooks / "ctx_guard_transcript.py").exists()

    def test_install_replaces_a_brew_link_with_a_real_file(self):
        self.make_legacy_install()
        cellar_file = self.make_brew_link("ctx_guard_config.py")
        (self.clone / "hooks" / "ctx_guard_config.py").write_text("new config\n")
        self.write_manifest(LEGACY_HOOKS)
        self.run_install_hooks(("ctx_guard_config.py",))
        target = self.hooks / "ctx_guard_config.py"
        assert not target.is_symlink()
        assert target.read_text() == "new config\n"
        assert cellar_file.read_text() == "brew copy\n"


sys.path.insert(0, str(HOOKS_DIR))


def run_merge_script(path, hooks_dir="/h", python="/opt/py"):
    return subprocess.run(
        [sys.executable, str(SETTINGS_SCRIPT), str(path), hooks_dir, python],
        capture_output=True,
        text=True,
    )


def user_entry(command):
    return {"hooks": [{"type": "command", "command": command}]}


class TestWriteThroughSymlink(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp())
        self.real = self.folder / "dotfiles" / "settings.json"
        self.real.parent.mkdir()
        self.real.write_text("{}")
        self.link = self.folder / "settings.json"
        self.link.symlink_to(self.real)

    def test_a_symlinked_settings_file_stays_a_symlink(self):
        run_merge_script(self.link)
        assert self.link.is_symlink()
        assert "Notification" in json.loads(self.real.read_text())["hooks"]

    def test_remove_through_a_symlink_keeps_the_link(self):
        run_merge_script(self.link)
        subprocess.run(
            [sys.executable, str(SETTINGS_SCRIPT), "--remove", str(self.link)], check=True
        )
        assert self.link.is_symlink()
        assert json.loads(self.real.read_text()).get("hooks", {}) == {}

    def test_the_backup_sits_next_to_the_real_file(self):
        run_merge_script(self.link)
        assert len(list(self.real.parent.glob("settings.json.bak.*"))) == 1


class TestNonAsciiSettings(unittest.TestCase):
    def test_non_ascii_text_is_written_as_is(self):
        folder = Path(tempfile.mkdtemp())
        path = folder / "settings.json"
        path.write_text(json.dumps({"note": "café ☕"}, ensure_ascii=False), encoding="utf-8")
        run_merge_script(path)
        text = path.read_text(encoding="utf-8")
        assert "café ☕" in text
        assert "\\u" not in text


class TestWarnOnUnusableShapes(unittest.TestCase):
    def merge(self, settings):
        path = Path(tempfile.mkdtemp()) / "settings.json"
        path.write_text(json.dumps(settings))
        return run_merge_script(path), path

    def test_a_non_list_event_value_is_reported_on_stderr(self):
        result, path = self.merge({"hooks": {"PreToolUse": {"oops": 1}}})
        assert "hooks.PreToolUse" in result.stderr
        assert json.loads(path.read_text())["hooks"]["PreToolUse"] == {"oops": 1}

    def test_an_entry_whose_hooks_is_not_a_list_is_reported_on_stderr(self):
        result, _path = self.merge({"hooks": {"Notification": [{"hooks": "nope"}]}})
        assert "hooks is not a list" in result.stderr

    def test_a_non_object_hooks_section_is_reported_on_stderr(self):
        result, _path = self.merge({"hooks": []})
        assert '"hooks"' in result.stderr

    def test_well_formed_settings_print_nothing(self):
        result, _path = self.merge({"hooks": {}})
        assert result.stderr == ""


class TestOrderIsKept(unittest.TestCase):
    def setUp(self):
        import ctx_guard_settings

        self.module = ctx_guard_settings

    def merge_twice(self, settings):
        once = self.module.merge_hooks(settings, "/h", "/opt/py")
        return json.loads(json.dumps(self.module.merge_hooks(once, "/h", "/opt/py")))

    def commands(self, settings, event):
        return [h["command"] for e in settings["hooks"][event] for h in e["hooks"]]

    def test_our_entry_stays_between_the_users_entries(self):
        first = self.module.merge_hooks({}, "/h", "/opt/py")
        ours = first["hooks"]["Notification"][0]
        settings = {"hooks": {"Notification": [user_entry("/a"), ours, user_entry("/b")]}}
        merged_settings = self.module.merge_hooks(settings, "/h", "/opt/py")
        commands = self.commands(merged_settings, "Notification")
        assert commands[0] == "/a" and commands[2] == "/b"
        assert "idle-compact" in commands[1]

    def test_two_of_our_entries_on_one_event_keep_their_order_around_a_user_entry(self):
        base = self.module.merge_hooks({}, "/h", "/opt/py")
        warn, status, _recall = base["hooks"]["UserPromptSubmit"]
        settings = {"hooks": {"UserPromptSubmit": [warn, user_entry("/mid"), status]}}
        commands = self.commands(
            self.module.merge_hooks(settings, "/h", "/opt/py"), "UserPromptSubmit"
        )
        assert ["ctxwarn" in commands[0], commands[1], "ctx-status" in commands[2]] == [
            True,
            "/mid",
            True,
        ]

    def test_a_new_entry_is_appended_after_the_users_entries(self):
        settings = {"hooks": {"Notification": [user_entry("/a")]}}
        commands = self.commands(self.module.merge_hooks(settings, "/h", "/opt/py"), "Notification")
        assert commands[0] == "/a" and "idle-compact" in commands[1]

    def test_merging_twice_changes_nothing(self):
        settings = {"hooks": {"Notification": [user_entry("/a")]}}
        once = json.loads(json.dumps(self.module.merge_hooks(settings, "/h", "/opt/py")))
        assert self.merge_twice({"hooks": {"Notification": [user_entry("/a")]}}) == once


class TestBackups(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp())
        self.path = self.folder / "settings.json"
        self.path.write_text("{}")

    def backups(self):
        return sorted(self.folder.glob("settings.json.bak.*"))

    def test_two_rewires_in_one_second_keep_both_backups(self):
        import ctx_guard_settings

        first = ctx_guard_settings.backup_settings(self.path)
        second = ctx_guard_settings.backup_settings(self.path)
        assert first != second and len(self.backups()) == 2

    def test_the_oldest_and_the_newest_five_backups_are_kept(self):
        import ctx_guard_settings

        made = [ctx_guard_settings.backup_settings(self.path) for _ in range(8)]
        names = [os.path.basename(b) for b in made]
        assert [b.name for b in self.backups()] == [names[0], *names[-5:]]

    def test_pruning_leaves_files_that_are_not_our_backups(self):
        import ctx_guard_settings

        keep = self.folder / "settings.json.bak.notes"
        keep.write_text("mine")
        for _ in range(7):
            ctx_guard_settings.backup_settings(self.path)
        assert keep.exists()

    def test_pruning_keeps_the_first_backup_and_drops_the_next_oldest(self):
        import ctx_guard_settings

        first = self.folder / "settings.json.bak.100"
        second = self.folder / "settings.json.bak.101"
        first.write_text("{}")
        second.write_text("{}")
        for _ in range(5):
            ctx_guard_settings.backup_settings(self.path)
        assert first.exists()
        assert not second.exists()

    def test_a_merge_that_changes_nothing_makes_no_backup(self):
        run_merge_script(self.path)
        before = len(self.backups())
        run_merge_script(self.path)
        assert len(self.backups()) == before

    def test_a_merge_that_changes_the_file_backs_it_up(self):
        run_merge_script(self.path)
        assert [b.read_text() for b in self.backups()] == ["{}"]


class TestCompiledFallback(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.hooks = self.home / "hooks"
        self.hooks.mkdir()
        self.bin_dir = self.home / ".claude/scripts/bin"
        self.bin_dir.mkdir(parents=True)
        (self.hooks / "ctxwarn").write_text(
            "import sys\nprint('python got', sys.stdin.read())\nsys.exit(0)\n"
        )

    def install_binary(self, body):
        binary = self.bin_dir / "ctxwarn"
        binary.write_text(body)
        binary.chmod(0o755)

    def run_command(self, env=None):
        command = command_built_under(str(self.home), str(self.hooks))
        return subprocess.run(
            ["/bin/sh", "-c", command],
            input="payload",
            capture_output=True,
            text=True,
            env={**os.environ, "HOME": str(self.home), **(env or {})},
        )

    def test_a_binary_that_cannot_start_falls_back_to_python_with_stdin_intact(self):
        self.install_binary("#!/nonexistent/interpreter\n")
        result = self.run_command()
        assert (result.returncode, result.stdout.strip()) == (0, "python got payload")

    def test_a_binary_that_runs_and_exits_nonzero_is_not_retried_in_python(self):
        self.install_binary("#!/bin/sh\ncat >/dev/null\necho binary ran\nexit 2\n")
        result = self.run_command()
        assert (result.returncode, result.stdout.strip()) == (2, "binary ran")

    def test_a_binary_that_runs_and_exits_zero_is_the_only_one_run(self):
        self.install_binary("#!/bin/sh\ncat >/dev/null\necho binary ran\n")
        assert self.run_command().stdout.strip() == "binary ran"

    def test_compiled_off_still_forces_python(self):
        self.install_binary("#!/bin/sh\necho binary ran\n")
        result = self.run_command({"CTX_GUARD_COMPILED": "off"})
        assert result.stdout.strip() == "python got payload"

    def test_the_new_command_is_recognised_as_ours_and_replaced(self):
        import ctx_guard_settings

        command = ctx_guard_settings.hook_command("/opt/py", "/h", "ctxwarn")
        entry = {"type": "command", "command": command}
        assert ctx_guard_settings.has_guarded_shape(entry)
        elsewhere = {"hooks": {"UserPromptSubmit": [{"hooks": [dict(entry)]}]}}
        merged_settings = ctx_guard_settings.merge_hooks(elsewhere, "/other", "/opt/py")
        scripts = [
            h["command"].split()[-1]
            for e in merged_settings["hooks"]["UserPromptSubmit"]
            for h in e["hooks"]
        ]
        assert scripts == ["/other/ctxwarn", "/other/ctx-status", "/other/recall"]

    def test_the_old_exec_shape_is_still_recognised_and_replaced(self):
        import ctx_guard_settings

        old = f"[ -f /x/ctxwarn ] || exit 0; {old_compiled_prefix('ctxwarn')}exec /opt/py -S /x/ctxwarn"
        entry = {"type": "command", "command": old}
        assert ctx_guard_settings.has_guarded_shape(entry)
        settings = {"hooks": {"UserPromptSubmit": [{"hooks": [entry]}]}}
        merged_settings = ctx_guard_settings.merge_hooks(settings, "/h", "/opt/py")
        commands = [
            h["command"] for e in merged_settings["hooks"]["UserPromptSubmit"] for h in e["hooks"]
        ]
        assert old not in commands and len(commands) == 3


FORMULA = ROOT / "Formula/claude-ctx-guard.rb"

RUBY_HARNESS = r"""
require "pathname"
class Formula
  def self.method_missing(*_args, &_block); end
  def self.test(*_args, &_block); end
  def self.respond_to_missing?(*_args); true; end
  def opoo(message); puts "WARN #{message}"; end
end
load ARGV[0]
formula = ClaudeCtxGuard.new
formula.link_hooks(Pathname.new(ARGV[1]), Pathname.new(ARGV[2]), Pathname.new(ARGV[3]))
"""


RUBY_SKILL_HARNESS = r"""
require "pathname"
class Formula
  def self.method_missing(*_args, &_block); end
  def self.test(*_args, &_block); end
  def self.respond_to_missing?(*_args); true; end
  def opoo(message); puts "WARN #{message}"; end
  def ohai(message); puts message; end
end
load ARGV[0]
formula = ClaudeCtxGuard.new
formula.link_skill(Pathname.new(ARGV[1]), Pathname.new(ARGV[2]), Pathname.new(ARGV[3]))
"""


@unittest.skipUnless(shutil.which("ruby"), "ruby is not installed")
class TestFormulaSkillLink(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)
        self.shipped = self.root / "Cellar/claude-ctx-guard/1.0/libexec/skills/ctxGuard/SKILL.md"
        self.shipped.parent.mkdir(parents=True)
        self.shipped.write_text("shipped skill\n")
        self.skill_dir = self.root / "home/.claude/skills/ctxGuard"
        self.manifest = self.root / "home/.claude/context-guard/installed-skill.sha256"

    def link(self):
        result = subprocess.run(
            [
                "ruby",
                "-e",
                RUBY_SKILL_HARNESS,
                str(FORMULA),
                str(self.shipped),
                str(self.skill_dir),
                str(self.manifest),
            ],
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr
        return result.stdout

    def users_skill(self, text):
        self.skill_dir.mkdir(parents=True)
        (self.skill_dir / "SKILL.md").write_text(text)

    def test_a_free_skill_name_gets_linked(self):
        self.link()
        assert (self.skill_dir / "SKILL.md").resolve() == self.shipped.resolve()

    def test_a_users_own_skill_is_left_alone_with_a_warning(self):
        self.users_skill("my own skill\n")
        out = self.link()
        assert (self.skill_dir / "SKILL.md").read_text() == "my own skill\n"
        assert "WARN" in out

    def test_a_copy_install_sh_recorded_is_replaced_by_the_link(self):
        self.users_skill("installed by install.sh\n")
        self.manifest.parent.mkdir(parents=True)
        digest = hashlib.sha256(b"installed by install.sh\n").hexdigest()
        self.manifest.write_text(f"{digest}  SKILL.md\n")
        self.link()
        assert (self.skill_dir / "SKILL.md").is_symlink()


@unittest.skipUnless(shutil.which("ruby"), "ruby is not installed")
class TestFormulaOwnership(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)
        self.shipped = self.root / "Cellar/claude-ctx-guard/1.0/libexec/hooks"
        self.shipped.mkdir(parents=True)
        (self.shipped / "ctxwarn").write_text("shipped\n")
        self.hooks = self.root / "home/.claude/scripts/hooks"
        self.hooks.mkdir(parents=True)
        self.manifest = self.root / "home/.claude/context-guard/installed-hooks.sha256"

    def link(self):
        result = subprocess.run(
            [
                "ruby",
                "-e",
                RUBY_HARNESS,
                str(FORMULA),
                str(self.shipped),
                str(self.hooks),
                str(self.manifest),
            ],
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr
        return result.stdout

    def points_to_shipped(self):
        target = self.hooks / "ctxwarn"
        return target.is_symlink() and target.resolve() == (self.shipped / "ctxwarn").resolve()

    def write_manifest(self, content):
        import hashlib

        self.manifest.parent.mkdir(parents=True, exist_ok=True)
        digest = hashlib.sha256(content.encode()).hexdigest()
        self.manifest.write_text(f"{digest}  ctxwarn\n")

    def test_a_free_name_gets_linked(self):
        self.link()
        assert self.points_to_shipped()

    def test_a_users_own_file_is_left_alone_with_a_warning(self):
        (self.hooks / "ctxwarn").write_text("my own script\n")
        out = self.link()
        assert (self.hooks / "ctxwarn").read_text() == "my own script\n"
        assert not (self.hooks / "ctxwarn").is_symlink()
        assert "WARN" in out and "not ours" in out

    def test_a_users_symlink_elsewhere_is_left_alone(self):
        elsewhere = self.root / "dotfiles/ctxwarn"
        elsewhere.parent.mkdir()
        elsewhere.write_text("mine\n")
        (self.hooks / "ctxwarn").symlink_to(elsewhere)
        self.link()
        assert (self.hooks / "ctxwarn").resolve() == elsewhere.resolve()

    def test_a_link_into_an_older_libexec_is_replaced(self):
        old = self.root / "Cellar/claude-ctx-guard/0.9/libexec/hooks/ctxwarn"
        old.parent.mkdir(parents=True)
        old.write_text("old\n")
        (self.hooks / "ctxwarn").symlink_to(old)
        self.link()
        assert self.points_to_shipped()

    def test_a_file_that_matches_the_manifest_is_replaced(self):
        (self.hooks / "ctxwarn").write_text("installed by install.sh\n")
        self.write_manifest("installed by install.sh\n")
        self.link()
        assert self.points_to_shipped()

    def test_an_edited_file_that_no_longer_matches_the_manifest_is_kept(self):
        (self.hooks / "ctxwarn").write_text("edited by hand\n")
        self.write_manifest("installed by install.sh\n")
        self.link()
        assert (self.hooks / "ctxwarn").read_text() == "edited by hand\n"

    def test_a_file_identical_to_the_shipped_hook_is_replaced(self):
        (self.hooks / "ctxwarn").write_text("shipped\n")
        self.link()
        assert self.points_to_shipped()

    def test_the_formula_is_a_template_without_a_made_up_hash(self):
        text = FORMULA.read_text()
        assert "vVERSION.tar.gz" in text
        assert 'sha256 "SHA256_OF_THE_TAG_TARBALL"' in text
        assert "heads/main.tar.gz" not in text
        assert re.search(r'^\s*version "', text, re.M) is None
