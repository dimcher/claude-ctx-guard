"""Tests for the settings merge and the transcript-reading fixes in ctxwarn and idle-compact."""
import importlib.machinery
import importlib.util
import json
import os
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parent))

from isolated_home import IsolatedHome

HOOKS_DIR = Path(__file__).parent.parent / "hooks"
SETTINGS_SCRIPT = HOOKS_DIR / "ctx_guard_settings.py"
ISOLATED_HOME = IsolatedHome()


def setUpModule():
    ISOLATED_HOME.start()


def tearDownModule():
    ISOLATED_HOME.stop()


def load_hook(name):
    path = HOOKS_DIR / name
    spec = importlib.util.spec_from_loader(name, importlib.machinery.SourceFileLoader(name, str(path)))
    mod = importlib.util.module_from_spec(spec)
    with patch.object(sys, "argv", [name]):
        spec.loader.exec_module(mod)
    return mod


class TestSettingsMerge(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()
        self.path = Path(self.dir) / "settings.json"

    def merge(self):
        return subprocess.run([sys.executable, str(SETTINGS_SCRIPT), str(self.path), "/h", "/opt/py"],
                              capture_output=True, text=True)

    def test_two_specs_on_one_event_both_survive_one_merge(self):
        module = load_hook("ctx_guard_settings.py")
        specs = [("PostToolUse", "Bash", "context-guard", 15), ("PostToolUse", "Read", "ctxwarn", 15)]
        with patch.object(module, "HOOK_SPECS", specs):
            merged = module.merge_hooks({}, "/h", "/opt/py")
        self.assertEqual([entry["matcher"] for entry in merged["hooks"]["PostToolUse"]], ["Bash", "Read"])

    def test_second_merge_changes_nothing(self):
        self.merge()
        first = self.path.read_text()
        self.merge()
        self.assertEqual(self.path.read_text(), first)

    def test_foreign_post_tool_hook_is_kept(self):
        self.path.write_text(json.dumps({"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "/x/mine"}]}]}}))
        self.merge()
        commands = [h["command"] for e in json.loads(self.path.read_text())["hooks"]["PostToolUse"] for h in e["hooks"]]
        self.assertEqual(commands, ["/x/mine"])

    def test_unparseable_settings_are_not_touched(self):
        broken = '{"env": {"A": "1"},, }'
        self.path.write_text(broken)
        result = self.merge()
        self.assertEqual(result.returncode, 2)
        self.assertEqual(self.path.read_text(), broken)

    def test_remove_does_not_create_a_missing_file(self):
        subprocess.run([sys.executable, str(SETTINGS_SCRIPT), "--remove", str(self.path)], check=True)
        self.assertFalse(self.path.exists())

    def test_paths_with_spaces_are_quoted_and_still_recognised(self):
        subprocess.run([sys.executable, str(SETTINGS_SCRIPT), str(self.path), "/My Home/hooks", "/opt/my py/python3"], check=True)
        entry = json.loads(self.path.read_text())["hooks"]["Notification"][0]
        self.assertEqual(entry["hooks"][0]["command"], "'/opt/my py/python3' '/My Home/hooks/idle-compact'")
        subprocess.run([sys.executable, str(SETTINGS_SCRIPT), "--remove", str(self.path)], check=True)
        self.assertEqual(json.loads(self.path.read_text()).get("hooks"), {})

    def test_file_mode_is_kept(self):
        self.path.write_text("{}")
        os.chmod(self.path, 0o600)
        self.merge()
        self.assertEqual(stat.S_IMODE(os.stat(self.path).st_mode), 0o600)


def usage_line(tokens, long_cache=0, short_cache=0):
    usage = {"input_tokens": tokens, "cache_read_input_tokens": 0}
    if long_cache or short_cache:
        usage["cache_creation"] = {"ephemeral_1h_input_tokens": long_cache, "ephemeral_5m_input_tokens": short_cache}
    return json.dumps({"type": "assistant", "message": {"model": "m", "usage": usage}}) + "\n"


class TestCtxwarnTranscriptReading(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("ctxwarn")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.transcript = os.path.join(self.tmpdir, "transcript.jsonl")
        self.mod.STATE_DIR = os.path.join(self.tmpdir, "state")
        os.makedirs(self.mod.STATE_DIR, exist_ok=True)

    def append(self, text):
        with open(self.transcript, "a") as handle:
            handle.write(text)

    def test_line_still_being_written_is_read_next_time(self):
        line = usage_line(90000)
        self.append(usage_line(1000) + line[:20])
        self.assertEqual(self.mod.scan_transcript_incremental(self.transcript, 5000)[0], 1000)
        self.append(line[20:])
        self.assertEqual(self.mod.scan_transcript_incremental(self.transcript, 5000)[0], 90000)

    def test_lines_left_when_time_runs_out_are_not_skipped(self):
        self.append(usage_line(1000) + usage_line(2000) + usage_line(3000))
        with patch.object(self.mod, "HOOK_TIME_BUDGET_MS", 0):
            self.assertEqual(self.mod.scan_transcript_incremental(self.transcript, 5000)[0], 0)
        self.assertEqual(self.mod.scan_transcript_incremental(self.transcript, 5000)[0], 3000)

    def test_size_is_kept_when_no_new_usage_arrives(self):
        self.append(usage_line(120000))
        self.mod.scan_transcript_incremental(self.transcript, 5000)
        self.append(json.dumps({"type": "user", "message": {"content": "hi"}}) + "\n")
        self.assertEqual(self.mod.scan_transcript_incremental(self.transcript, 5000)[0], 120000)

    def test_line_separator_inside_a_string_does_not_split_the_line(self):
        entry = json.loads(usage_line(70000))
        entry["message"]["content"] = "a b"
        self.append(json.dumps(entry, ensure_ascii=False) + "\n")
        self.assertEqual(self.mod.scan_transcript_incremental(self.transcript, 5000)[0], 70000)


class TestIdleCompactTranscriptAndClaims(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.transcript = os.path.join(self.tmpdir, "transcript.jsonl")

    def write(self, text):
        with open(self.transcript, "w", encoding="utf-8") as handle:
            handle.write(text)

    def test_tail_lines_split_on_newline_only(self):
        entry = json.loads(usage_line(80000))
        entry["message"]["content"] = "a b\u0085c"
        self.write(json.dumps(entry, ensure_ascii=False) + "\n")
        self.assertEqual(self.mod.context_tokens(self.transcript), 80000)

    def test_claim_lasts_as_long_as_the_backed_off_wait(self):
        self.assertEqual(self.mod.claim_wait_seconds(), 900)

    def test_old_pending_claim_outlives_the_longest_wait(self):
        entry = {"status": "pending", "mtime": 1, "ts": time.time() - 800}
        self.assertTrue(self.mod.already_handled(entry, 1))

    def test_claim_expires_after_its_own_wait(self):
        entry = {"status": "pending", "mtime": 1, "ts": time.time() - 1100, "wait": 900}
        self.assertFalse(self.mod.already_handled(entry, 1))


if __name__ == "__main__":
    unittest.main()
