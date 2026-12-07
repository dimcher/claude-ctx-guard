#!/usr/bin/env python3
"""Tests for the settings.json merge done by install.sh and the Homebrew formula."""
import json
import os
import re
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


def merge_settings_function():
    text = INSTALL_SH.read_text()
    return re.search(r"^merge_settings\(\) \{.*?^\}", text, re.S | re.M).group(0)


def run_install_merge(home):
    script = "\n".join([
        "set -e",
        "info() { :; }",
        "ok() { :; }",
        f'HOME="{home}"',
        f'SETTINGS_FILE="{home}/.claude/settings.json"',
        f'HOOKS_DIR="{HOOKS_DIR}"',
        merge_settings_function(),
        "merge_settings",
    ])
    subprocess.run(["bash", "-c", script], check=True, capture_output=True, text=True,
                   env={**os.environ, "HOME": str(home)})
    return json.loads((Path(home) / ".claude" / "settings.json").read_text())


def our_entries(settings, event):
    return [e for e in settings["hooks"][event]
            if any("context-guard" in h["command"] or "ctxwarn" in h["command"]
                   or "idle-compact" in h["command"] for h in e["hooks"])]


class TestInstallMergeSettings(unittest.TestCase):

    def setUp(self):
        self.home = tempfile.mkdtemp()

    def test_wires_session_start_compact(self):
        settings = run_install_merge(self.home)
        entry = our_entries(settings, "SessionStart")[0]
        self.assertEqual(entry["matcher"], "compact")
        self.assertTrue(entry["hooks"][0]["command"].endswith("/context-guard"))

    def test_sets_timeouts_on_every_event(self):
        settings = run_install_merge(self.home)
        for event, timeout in EXPECTED_TIMEOUTS.items():
            with self.subTest(event=event):
                self.assertEqual(our_entries(settings, event)[0]["hooks"][0]["timeout"], timeout)

    def test_keeps_existing_matchers(self):
        settings = run_install_merge(self.home)
        self.assertEqual(our_entries(settings, "PreToolUse")[0]["matcher"], "Bash|Read")
        self.assertEqual(our_entries(settings, "Notification")[0]["matcher"], "idle_prompt")
        self.assertNotIn("matcher", our_entries(settings, "UserPromptSubmit")[0])

    def test_second_run_changes_nothing(self):
        first = run_install_merge(self.home)
        second = run_install_merge(self.home)
        self.assertEqual(first, second)

    def test_old_entries_are_replaced_and_foreign_hooks_kept(self):
        settings_path = Path(self.home) / ".claude" / "settings.json"
        settings_path.parent.mkdir(parents=True)
        old = {"hooks": {
            "PreToolUse": [
                {"matcher": "Bash|Read", "hooks": [{"type": "command", "command": "/usr/bin/python3 /old/context-guard"}]},
                {"matcher": "Edit", "hooks": [{"type": "command", "command": "/bin/other"}]},
            ],
            "Stop": [{"hooks": [{"type": "command", "command": "/bin/stop"}]}],
        }}
        settings_path.write_text(json.dumps(old))
        settings = run_install_merge(self.home)
        commands = [h["command"] for e in settings["hooks"]["PreToolUse"] for h in e["hooks"]]
        self.assertNotIn("/usr/bin/python3 /old/context-guard", commands)
        self.assertIn("/bin/other", commands)
        self.assertEqual(len(our_entries(settings, "PreToolUse")), 1)
        self.assertEqual(settings["hooks"]["Stop"], old["hooks"]["Stop"])

    def test_script_takes_python_path_from_argument(self):
        settings_path = Path(self.home) / "settings.json"
        subprocess.run([sys.executable, str(SETTINGS_SCRIPT), str(settings_path), "/h", "/opt/py"],
                       check=True, env={**os.environ, "HOME": self.home})
        settings = json.loads(settings_path.read_text())
        self.assertEqual(settings["hooks"]["Notification"][0]["hooks"][0]["command"], "/opt/py /h/idle-compact")


if __name__ == "__main__":
    unittest.main()
