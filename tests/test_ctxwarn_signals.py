"""Per-session ctxwarn signals, pruning of old state, safe env parsing and config.json validation."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from isolated_home import IsolatedHome

HOOKS_DIR = Path(__file__).parent.parent / "hooks"
ISOLATED_HOME = IsolatedHome()
DAY = 24 * 3600
HEX_NAME = "0123456789abcdef0123456789abcdef"


def setUpModule():
    ISOLATED_HOME.start()
    sys.path.insert(0, str(HOOKS_DIR))


def tearDownModule():
    ISOLATED_HOME.stop()


def home():
    return Path(os.environ["HOME"])


def guard_dir():
    return home() / ".claude" / "context-guard"


def state_dir():
    return home() / ".claude" / "scripts" / "hooks" / ".ctxwarn-state"


def usage_line(tokens):
    return json.dumps({"message": {"usage": {"input_tokens": tokens}}}) + "\n"


def make_transcript(directory, name, tokens):
    path = Path(directory) / name
    path.write_text(usage_line(tokens))
    return path


def run_hook(name, payload, env=None):
    result = subprocess.run(
        [sys.executable, str(HOOKS_DIR / name)],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        timeout=20,
        env={**os.environ, **(env or {})},
    )
    return result


def run_ctxwarn(transcript, session_id=None, env=None):
    payload = {"transcript_path": str(transcript)}
    if session_id:
        payload["session_id"] = session_id
    return run_hook("ctxwarn", payload, env)


def session_signal(key):
    return json.loads((guard_dir() / "signals" / "sessions" / f"{key}.json").read_text())


def status_message(payload):
    result = run_hook("ctx-status", {"prompt": "/ctx-status", **payload})
    return json.loads(result.stdout)["systemMessage"]


def age_file(path, days):
    stamp = time.time() - days * DAY
    os.utime(path, (stamp, stamp))


def clear_state():
    import shutil

    shutil.rmtree(guard_dir(), ignore_errors=True)
    shutil.rmtree(state_dir().parent, ignore_errors=True)


class TestPerSessionSignals(unittest.TestCase):
    def setUp(self):
        clear_state()
        self.dir = tempfile.mkdtemp()

    def test_two_sessions_each_get_their_own_signal(self):
        big = make_transcript(self.dir, "a.jsonl", 90000)
        small = make_transcript(self.dir, "b.jsonl", 1000)
        run_ctxwarn(big, "session-a")
        run_ctxwarn(small, "session-b")
        assert session_signal("session-a")["tokens"] == 90000
        assert session_signal("session-b")["tokens"] == 1000

    def test_the_shared_signal_file_is_still_written_for_other_readers(self):
        run_ctxwarn(make_transcript(self.dir, "a.jsonl", 90000), "session-a")
        shared = json.loads((guard_dir() / "signals" / "ctxwarn.json").read_text())
        assert shared["tokens"] == 90000

    def test_without_a_session_id_the_transcript_hash_names_the_signal(self):
        transcript = make_transcript(self.dir, "a.jsonl", 70000)
        run_ctxwarn(transcript)
        key = hashlib.md5(str(transcript).encode()).hexdigest()
        assert session_signal(key)["tokens"] == 70000

    def test_a_session_id_with_path_characters_stays_inside_the_folder(self):
        run_ctxwarn(make_transcript(self.dir, "a.jsonl", 70000), "../../evil id")
        folder = guard_dir() / "signals" / "sessions"
        names = [p.name for p in folder.glob("*.json") if not p.name.startswith(".")]
        assert names == ["______evil_id.json"]

    def test_ctx_status_shows_the_numbers_of_its_own_session(self):
        run_ctxwarn(make_transcript(self.dir, "a.jsonl", 90000), "session-a")
        run_ctxwarn(make_transcript(self.dir, "b.jsonl", 1000), "session-b")
        assert "Context: 90k tokens" in status_message({"session_id": "session-a"})
        assert "Context: 1k tokens" in status_message({"session_id": "session-b"})

    def test_ctx_status_for_a_session_without_a_signal_yet_shows_no_data(self):
        run_ctxwarn(make_transcript(self.dir, "a.jsonl", 90000), "session-a")
        message = status_message({"session_id": "brand-new"})
        assert "no data for this session yet" in message
        assert "90k" not in message

    def test_ctx_status_without_a_session_reads_the_shared_signal(self):
        run_ctxwarn(make_transcript(self.dir, "a.jsonl", 90000), "session-a")
        assert "Context: 90k tokens" in status_message({})


class TestPruning(unittest.TestCase):
    def setUp(self):
        clear_state()
        self.dir = tempfile.mkdtemp()
        self.transcript = make_transcript(self.dir, "a.jsonl", 1000)

    def plant(self, directory, name, days):
        directory.mkdir(parents=True, exist_ok=True)
        path = directory / name
        path.write_text("{}")
        age_file(path, days)
        return path

    def test_old_session_signals_are_removed_and_fresh_ones_kept(self):
        sessions = guard_dir() / "signals" / "sessions"
        old = self.plant(sessions, "old.json", 5)
        fresh = self.plant(sessions, "fresh.json", 1)
        run_ctxwarn(self.transcript, "now")
        assert not old.exists()
        assert fresh.exists()

    def test_old_scan_state_files_are_removed_and_other_files_kept(self):
        old = self.plant(state_dir(), HEX_NAME, 20)
        fresh = self.plant(state_dir(), HEX_NAME[::-1], 5)
        unrelated = self.plant(state_dir(), "notes.txt", 40)
        run_ctxwarn(self.transcript, "now")
        assert not old.exists()
        assert fresh.exists()
        assert unrelated.exists()

    def test_pruning_runs_at_most_once_a_day(self):
        run_ctxwarn(self.transcript, "now")
        old = self.plant(state_dir(), HEX_NAME, 20)
        run_ctxwarn(self.transcript, "now")
        assert old.exists()
        age_file(state_dir() / ".prune-stamp.json", 2)
        run_ctxwarn(self.transcript, "now")
        assert not old.exists()


class TestSafeEnvParsing(unittest.TestCase):
    def setUp(self):
        clear_state()
        self.dir = tempfile.mkdtemp()

    def warns(self, transcript, env):
        result = run_ctxwarn(transcript, "s", env)
        assert result.returncode == 0, result.stderr
        return bool(result.stdout.strip())

    def test_ctxwarn_still_warns_with_invalid_numbers_in_env(self):
        transcript = make_transcript(self.dir, "a.jsonl", 90000)
        for name in (
            "CTXWARN_TOKENS",
            "CTXWARN_COMPACTIONS",
            "HOOK_TIME_BUDGET_MS",
            "CTXWARN_COOLDOWN",
        ):
            with self.subTest(name=name):
                clear_state()
                assert self.warns(transcript, {name: "abc"})

    def test_bash_budget_trims_with_an_invalid_output_limit(self):
        text = "".join(f"{i} abcdef\n" for i in range(2500))
        payload = {"tool_name": "Bash", "tool_response": {"stdout": text, "stderr": ""}}
        result = run_hook("bash-budget", payload, {"BASH_MAX_OUTPUT_LENGTH": "abc"})
        assert result.returncode == 0
        assert "updatedToolOutput" in result.stdout


class TestConfigValidation(unittest.TestCase):
    def setUp(self):
        clear_state()
        import ctx_guard_config

        self.config = ctx_guard_config
        self.config.CONFIG_PATH = str(guard_dir() / "config.json")
        self.config.CALIBRATED_PATH = str(guard_dir() / "calibrated_thresholds.json")

    def resolve_with(self, key, raw):
        self.config.save_config({key: raw})
        return self.config.resolve(key)

    def test_values_of_the_wrong_type_or_range_fall_back_to_the_default(self):
        bad = [True, False, 0, -5, "70000", 5000, 99999999, None, [1]]
        for raw in bad:
            with self.subTest(raw=raw):
                assert self.resolve_with("idle_compact_tokens", raw) == (60000, "default")

    def test_a_float_key_rejects_bools_and_values_outside_zero_to_one(self):
        for raw in (True, False, 1.5, -0.1, "0.5"):
            with self.subTest(raw=raw):
                assert self.resolve_with("idle_compact_cache_ratio", raw) == (0.85, "default")

    def test_good_values_are_still_used(self):
        assert self.resolve_with("idle_compact_tokens", 70000) == (70000, "config.json")
        assert self.resolve_with("idle_compact_cache_ratio", 1) == (1.0, "config.json")
        assert self.resolve_with("idle_compact_wait", 600) == (600, "config.json")

    def test_a_bad_config_value_falls_through_to_calibrated(self):
        self.config.save_config({"idle_compact_tokens": True})
        calibrated = {os.getcwd(): {"compact_threshold": 50000}}
        Path(self.config.CALIBRATED_PATH).write_text(json.dumps(calibrated))
        assert self.config.resolve("idle_compact_tokens") == (50000, "calibrated")

    def test_a_bool_in_calibrated_is_skipped(self):
        Path(self.config.CALIBRATED_PATH).parent.mkdir(parents=True, exist_ok=True)
        calibrated = {os.getcwd(): {"compact_threshold": True}}
        Path(self.config.CALIBRATED_PATH).write_text(json.dumps(calibrated))
        assert self.config.resolve("idle_compact_tokens") == (60000, "default")


if __name__ == "__main__":
    unittest.main()
