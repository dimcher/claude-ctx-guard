#!/usr/bin/env python3
"""Tests for the settings.json merge done by install.sh and the Homebrew formula."""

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
        assert settings["hooks"]["Stop"] == old["hooks"]["Stop"]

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
        assert result["hooks"] == {}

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
        assert result["hooks"] == {}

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
        assert result["hooks"] == {}

    def test_remove_with_a_hooks_dir_argument_recognises_that_dir(self):
        home = tempfile.mkdtemp()
        path = Path(home) / "settings.json"
        entry = {"type": "command", "command": "python3 /custom/place/ctxwarn"}
        path.write_text(json.dumps({"hooks": {"UserPromptSubmit": [{"hooks": [entry]}]}}))
        subprocess.run(
            [sys.executable, str(SETTINGS_SCRIPT), "--remove", str(path), "/custom/place"],
            check=True,
        )
        assert json.loads(path.read_text())["hooks"] == {}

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
    "manifest_complete",
    "legacy_install_wired",
    "detect_legacy_install",
    "hook_is_replaceable",
    "remove_owned_file",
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
                f'HOME="{self.home}"',
                f'HOOKS_DIR="{self.hooks}"',
                f'STATE_DIR="{self.state}"',
                f'HOOK_MANIFEST="{self.state}/installed-hooks.sha256"',
                f'CLONE_DIR="{self.clone}"',
                f"PURGE={purge}",
                f'SETTINGS_FILE="{self.home}/settings.json"',
                "LEGACY_WIRED=false",
                "CORE_HOOKS=(" + " ".join(LEGACY_HOOKS) + ")",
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
        self.run_bash(
            OWNERSHIP_FUNCTIONS + ("remove_shared_files",),
            f"{install_assignment('SHARED_FILES')}\n{install_assignment('CORE_HOOKS')}\nremove_shared_files",
        )
        assert mine.exists()

    def test_hook_scripts_loop_only_removes_recorded_files(self):
        (self.hooks / "idle-compact").write_text("ours\n")
        (self.hooks / "context-base").write_text("users\n")
        self.record("idle-compact")
        self.run_bash(
            OWNERSHIP_FUNCTIONS + ("remove_hook_scripts",),
            f"{install_assignment('CORE_HOOKS')}\nremove_hook_scripts",
        )
        assert not (self.hooks / "idle-compact").exists()
        assert (self.hooks / "context-base").exists()


STATE_FUNCTIONS = ("state_dir_is_safe_to_move", "retire_state_dir")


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
            'export PATH="$HOME/bin:$PATH"\nexport SMART_COMPACT=1\n'
            "# SMART_COMPACT was a smart score idea\nalias ll='ls -l'\n"
        )
        assert rc.read_text() == (
            "export PATH=\"$HOME/bin:$PATH\"\n# SMART_COMPACT was a smart score idea\nalias ll='ls -l'\n"
        )

    def test_a_bare_assignment_is_removed_too(self):
        rc = self.clean("SMART_COMPACT=on\nkeep=1\n")
        assert rc.read_text() == "keep=1\n"

    def test_a_line_that_only_mentions_the_name_is_kept(self):
        text = 'echo "SMART_COMPACT is gone"\n'
        assert self.clean(text).read_text() == text

    def test_the_rc_file_is_backed_up_before_it_is_edited(self):
        original = "export SMART_COMPACT=1\nkeep=1\n"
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
    "manifest_complete",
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
            "hook_is_ours manifest_complete legacy_install_wired detect_legacy_install "
            "hook_is_replaceable install_hook_file"
        ).split()
        install_hooks = shell_function("install_hooks").replace(
            "ctx_guard_config.py ctx_guard_settings.py ctx_guard_trim_check.py "
            "ctx_guard_compact_points.py ctx_guard_log.py",
            " ".join(modules),
        )
        script = "\n".join(
            [
                "set -euo pipefail",
                "ok() { :; }; info() { :; }; warn() { echo WARN $*; }",
                "install_bin_scripts() { :; }",
                f'HOOKS_DIR="{self.hooks}"',
                f'STATE_DIR="{self.state}"',
                f'HOOK_MANIFEST="{self.state}/installed-hooks.sha256"',
                f'SETTINGS_FILE="{self.home}/settings.json"',
                f'CLONE_DIR="{self.clone}"',
                "LEGACY_WIRED=false",
                "CORE_HOOKS=(" + " ".join(LEGACY_HOOKS[:-1]) + ")",
                *[shell_function(name) for name in wanted],
                install_hooks,
                "detect_legacy_install",
                "install_hooks",
            ]
        )
        subprocess.run(["bash", "-c", script], check=True, capture_output=True, text=True)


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

    def test_update_replaces_every_hook_when_the_manifest_is_partial(self):
        self.make_legacy_install()
        self.write_manifest(["ctx_guard_config.py"])
        self.run_update(*LEGACY_HOOKS)
        assert [(self.hooks / n).read_text() for n in LEGACY_HOOKS] == [
            f"new {n}\n" for n in LEGACY_HOOKS
        ]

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
        warn, status = base["hooks"]["UserPromptSubmit"]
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

    def test_only_the_newest_five_backups_are_kept(self):
        import ctx_guard_settings

        for _ in range(8):
            ctx_guard_settings.backup_settings(self.path)
        assert len(self.backups()) == 5

    def test_pruning_leaves_files_that_are_not_our_backups(self):
        import ctx_guard_settings

        keep = self.folder / "settings.json.bak.notes"
        keep.write_text("mine")
        for _ in range(7):
            ctx_guard_settings.backup_settings(self.path)
        assert keep.exists()

    def test_pruning_drops_the_oldest(self):
        import ctx_guard_settings

        old = self.folder / "settings.json.bak.100"
        old.write_text("{}")
        for _ in range(5):
            ctx_guard_settings.backup_settings(self.path)
        assert not old.exists()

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
        assert scripts == ["/other/ctxwarn", "/other/ctx-status"]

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
        assert old not in commands and len(commands) == 2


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
