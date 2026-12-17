"""Tests for the idle-compact, calibrate-thresholds and session-snapshot review fixes."""

import importlib.machinery
import importlib.util
import json
import os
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
DOCS_DIR = Path(__file__).parent.parent / "docs"
ISOLATED_HOME = IsolatedHome()
PADDING_BYTES = 3_000_000


def setUpModule():
    ISOLATED_HOME.start()


def tearDownModule():
    ISOLATED_HOME.stop()


def load_hook(name):
    spec = importlib.util.spec_from_loader(
        name, importlib.machinery.SourceFileLoader(name, str(HOOKS_DIR / name))
    )
    mod = importlib.util.module_from_spec(spec)
    with patch.object(sys, "argv", [name]):
        spec.loader.exec_module(mod)
    return mod


def usage(tokens, **extra):
    return {"type": "assistant", "message": {"usage": {"input_tokens": tokens, **extra}}}


def boundary():
    return {"type": "system", "subtype": "compact_boundary"}


def summary():
    return {"type": "user", "isCompactSummary": True}


def attachment():
    return {"type": "attachment"}


def padding_line():
    return {"type": "ai-title", "title": "x" * 1000}


def padding(total_bytes=PADDING_BYTES):
    return [padding_line() for _ in range(total_bytes // 1000)]


def write_lines(entries):
    path = os.path.join(tempfile.mkdtemp(), "t.jsonl")
    with open(path, "w") as handle:
        for entry in entries:
            handle.write(json.dumps(entry) + "\n")
    return path


class TestEchoIsGone(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_confirming_a_compact_never_types_into_the_terminal(self):
        path = write_lines([usage(20000)])
        with (
            patch.object(self.mod, "run_iterm") as run_iterm,
            patch.object(self.mod, "notify_macos"),
            patch.object(self.mod, "reset_misses"),
            patch.object(self.mod, "log"),
            patch.object(self.mod, "_record_worker_outcome"),
        ):
            self.mod.record_confirmed("s1", path, "/dev/ttys001", {"tokens": 90000})
        run_iterm.assert_not_called()


def boundary_with_post(post):
    return {
        **boundary(),
        "compactMetadata": {"trigger": "manual", "preTokens": 180000, "postTokens": post},
    }


class TestPostCompactTokens(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_reads_the_boundary_when_no_turn_followed_the_compact(self):
        path = write_lines([usage(180000), boundary_with_post(31000), summary()])
        assert self.mod.post_compact_tokens(path) == 31000
        assert self.mod.context_tokens(path) == 0

    def test_prefers_the_first_turn_after_the_compact(self):
        path = write_lines([usage(180000), boundary_with_post(31000), usage(33000)])
        assert self.mod.post_compact_tokens(path) == 33000

    def test_is_zero_for_a_boundary_without_metadata(self):
        path = write_lines([usage(180000), boundary()])
        assert self.mod.post_compact_tokens(path) == 0

    def test_a_confirmed_compact_logs_the_size_it_shrank_to(self):
        path = write_lines([usage(180000), boundary_with_post(31000), summary()])
        with (
            patch.object(self.mod, "notify_macos") as notify,
            patch.object(self.mod, "reset_misses"),
            patch.object(self.mod, "log") as log,
            patch.object(self.mod, "_record_worker_outcome") as outcome,
        ):
            self.mod.record_confirmed("s1", path, "/dev/ttys001", {"tokens": 180000})
        assert log.call_args[0][0]["post_tokens"] == 31000
        assert outcome.call_args.kwargs["post_tokens"] == 31000
        assert "180k → 31k" in notify.call_args[0][1]


class TestCompactSessionNow(unittest.TestCase):
    STARTED = 1_800_000_000.0

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def session(self, pid, session_id="abc", started=STARTED):
        return {"pid": pid, "sessionId": session_id, "startedAt": started * 1000}

    def sessions_dir(self, *entries):
        folder = tempfile.mkdtemp()
        for entry in entries:
            Path(folder, f"{entry['pid']}.json").write_text(json.dumps(entry))
        return folder

    def facts(self, command="claude", started=STARTED):
        def by_pid(pid):
            return {"tty": f"ttys{pid % 100:03d}", "started": started, "command": command}

        return by_pid

    def run_now(self, folder, screens, facts=None):
        with (
            patch.object(self.mod, "CLAUDE_SESSIONS_DIR", folder),
            patch.object(self.mod, "process_facts", side_effect=facts or self.facts()),
            patch.object(self.mod, "run_iterm", side_effect=screens) as run_iterm,
            patch.object(self.mod, "log") as log,
        ):
            result = self.mod.compact_session_now("abc")
        return result, run_iterm, log

    def test_types_compact_into_the_tab_of_that_session(self):
        folder = self.sessions_dir(self.session(4204), self.session(99, "other"))
        result, run_iterm, log = self.run_now(folder, ["❯ \n", "sent"])
        assert result == "sent"
        assert run_iterm.call_args_list[-1][0][:2] == ("/dev/ttys004", "send")
        assert log.call_args[0][0]["outcome"] == "sent"

    def test_does_not_type_over_text_in_the_prompt(self):
        folder = self.sessions_dir(self.session(4204))
        result, run_iterm, _ = self.run_now(folder, ["❯ half typed\n"])
        assert result == "prompt-not-empty"
        assert run_iterm.call_count == 1

    def test_a_session_without_a_terminal_is_reported(self):
        folder = self.sessions_dir(self.session(99, "other"))
        result, run_iterm, _ = self.run_now(folder, [])
        assert result == "no-terminal"
        run_iterm.assert_not_called()

    def test_a_reused_pid_that_is_not_claude_is_not_trusted(self):
        folder = self.sessions_dir(self.session(4204))
        result, run_iterm, _ = self.run_now(folder, [], facts=self.facts(command="zsh"))
        assert result == "no-terminal"
        run_iterm.assert_not_called()

    def test_a_claude_started_at_another_time_is_not_trusted(self):
        folder = self.sessions_dir(self.session(4204))
        later = self.facts(started=self.STARTED + 3600)
        result, run_iterm, _ = self.run_now(folder, [], facts=later)
        assert result == "no-terminal"
        run_iterm.assert_not_called()

    def test_two_live_terminals_for_one_session_type_nothing(self):
        folder = self.sessions_dir(self.session(4204), self.session(4205))
        result, run_iterm, _ = self.run_now(folder, [])
        assert result == "several-terminals"
        run_iterm.assert_not_called()

    def test_iterm_not_running_is_not_reported_as_text_in_the_prompt(self):
        folder = self.sessions_dir(self.session(4204))
        result, run_iterm, _ = self.run_now(folder, ["no-iterm"])
        assert result == "no-iterm"
        assert run_iterm.call_count == 1

    def test_elapsed_time_from_ps_is_read_in_all_its_forms(self):
        assert self.mod.elapsed_seconds("03:04") == 184
        assert self.mod.elapsed_seconds("02:03:04") == 7384
        assert self.mod.elapsed_seconds("5-02:03:04") == 5 * 86400 + 7384

    def test_every_outcome_has_a_plain_reply(self):
        outcomes = (
            "sent",
            "no-terminal",
            "several-terminals",
            "no-iterm",
            "no-match",
            "iterm-timeout",
        )
        for outcome in (*outcomes, "prompt-not-empty", "background-work"):
            assert outcome in self.mod.PANEL_REPLIES


class TestSessionBaseTokens(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def base(self, entries):
        return self.mod.session_base_tokens(write_lines(entries))

    def test_first_usage_of_the_file_when_the_tail_holds_no_marker(self):
        entries = [usage(20000), *padding(), usage(90000), usage(95000)]
        assert self.base(entries) == 20000

    def test_usage_after_a_compact_that_is_older_than_the_tail(self):
        entries = [usage(50000), boundary(), summary(), usage(20000), *padding(), usage(90000)]
        assert self.base(entries) == 20000

    def test_boundary_attachment_summary_count_as_one_compact(self):
        entries = [
            usage(50000),
            boundary(),
            attachment(),
            summary(),
            usage(20000),
            *padding(),
            usage(90000),
        ]
        assert self.base(entries) == 20000

    def test_last_of_several_compacts_wins(self):
        entries = [
            usage(10000),
            boundary(),
            summary(),
            usage(30000),
            *padding(),
            boundary(),
            attachment(),
            summary(),
            usage(40000),
            usage(95000),
        ]
        assert self.base(entries) == 40000

    def test_marker_inside_the_tail_still_works(self):
        entries = [usage(50000), *padding(), boundary(), summary(), usage(25000), usage(95000)]
        assert self.base(entries) == 25000

    def test_many_marker_words_on_few_long_lines_parse_each_line_once(self):
        mention = "compact_boundary isCompactSummary " * 100
        heavy = {"type": "user", "message": {"content": mention * 15}}
        entries = [usage(20000), *[heavy] * 20, usage(90000)]
        path = write_lines(entries)
        started = time.monotonic()
        with patch.object(self.mod, "parse_entry", wraps=self.mod.parse_entry) as parsed:
            base = self.mod.session_base_tokens(path)
        assert base == 20000
        assert parsed.call_count < 100
        assert time.monotonic() - started < 2

    def test_marker_word_inside_ordinary_text_is_not_a_marker(self):
        text = {
            "type": "user",
            "message": {"content": "talk about compact_boundary and isCompactSummary"},
        }
        assert self.base([usage(20000), text, usage(30000)]) == 20000

    def test_a_line_longer_than_one_scan_chunk_is_read_whole(self):
        long_line = {"type": "ai-title", "title": "y" * 5000}
        entries = [usage(50000), boundary(), summary(), usage(20000), long_line, usage(90000)]
        with patch.object(self.mod, "BASE_SCAN_CHUNK_BYTES", 700):
            assert self.base(entries) == 20000

    def test_small_scan_chunks_find_a_marker_far_from_the_end(self):
        entries = [usage(50000), boundary(), summary(), usage(20000), *padding(20000), usage(90000)]
        with patch.object(self.mod, "BASE_SCAN_CHUNK_BYTES", 3000):
            assert self.base(entries) == 20000

    def test_file_without_usage_has_base_zero(self):
        assert self.base([padding_line()]) == 0

    def test_empty_file_has_base_zero(self):
        assert self.base([]) == 0


class TestScreenTravelsThroughAFile(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def run_with_stub(self, action, expected):
        seen = {}

        def fake_run(argv, **kwargs):
            seen["argv"] = list(argv)
            path = argv[5]
            seen["content"] = Path(path).read_bytes() if path else None
            seen["exists_during"] = bool(path) and os.path.exists(path)
            return subprocess.CompletedProcess(argv, 0, stdout="sent\n", stderr="")

        with patch.object(self.mod.subprocess, "run", side_effect=fake_run):
            result = self.mod.run_iterm("/dev/ttys001", action, expected)
        return result, seen

    def test_a_huge_screen_is_not_an_argv_element(self):
        screen = ("scrollback line\n" * 400_000) + "❯"
        _, seen = self.run_with_stub("send", screen)
        assert all(len(part) < 100_000 for part in seen["argv"][5:])
        assert seen["content"] == screen.encode("utf-8")

    def test_the_file_exists_during_the_call_and_is_removed_after(self):
        _, seen = self.run_with_stub("send", "❯")
        assert seen["exists_during"]
        assert not os.path.exists(seen["argv"][5])

    def test_a_read_passes_no_file(self):
        _, seen = self.run_with_stub("read", "")
        assert seen["argv"][5] == ""

    def test_the_osascript_answer_is_returned_without_its_newline(self):
        result, _ = self.run_with_stub("send", "❯")
        assert result == "sent"

    def test_the_file_is_removed_when_osascript_fails(self):
        paths = []

        def failing_run(argv, **kwargs):
            paths.append(argv[5])
            raise subprocess.TimeoutExpired(argv, 10)

        with patch.object(self.mod.subprocess, "run", side_effect=failing_run):
            with self.assertRaises(subprocess.TimeoutExpired):
                self.mod.run_iterm("/dev/ttys001", "send", "❯")
        assert not os.path.exists(paths[0])


class TestAutoCalibrateCooldown(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.mod.SESSION_OUTCOMES_PATH = os.path.join(self.tmpdir, "outcomes.jsonl")
        self.mod.CALIBRATE_PATH = os.path.join(self.tmpdir, "calibrated.json")
        with open(self.mod.SESSION_OUTCOMES_PATH, "w") as handle:
            for _ in range(10):
                handle.write(json.dumps({"ts": time.time()}) + "\n")
        self.env = {k: v for k, v in os.environ.items() if k != "IDLE_COMPACT_AUTO_CALIBRATE"}

    def run_twice(self):
        with (
            patch.dict(os.environ, self.env, clear=True),
            patch.object(self.mod, "log", lambda entry: None),
            patch.object(self.mod.subprocess, "Popen") as popen,
        ):
            self.mod.maybe_auto_calibrate()
            self.mod.maybe_auto_calibrate()
        return popen

    def write_outcomes(self, records):
        with open(self.mod.SESSION_OUTCOMES_PATH, "w") as handle:
            for record in records:
                handle.write(json.dumps({"ts": time.time(), **record}) + "\n")

    def test_snapshot_records_do_not_count_toward_the_trigger(self):
        self.write_outcomes([{"source": "session-snapshot"}] * 7 + [{"source": "stop-hook"}] * 7)
        assert self.run_twice().call_count == 0

    def test_real_records_still_trigger_among_snapshots(self):
        self.write_outcomes([{"source": "session-snapshot"}] * 9 + [{}] * 5)
        assert self.run_twice().call_count == 1

    def test_too_few_real_records_among_snapshots_do_not_trigger(self):
        self.write_outcomes([{"source": "session-snapshot"}] * 9 + [{}] * 4)
        assert self.run_twice().call_count == 0

    def test_a_run_that_writes_nothing_still_starts_the_cooldown(self):
        assert self.run_twice().call_count == 1

    def test_the_attempt_stamp_sits_next_to_the_calibrated_file(self):
        self.run_twice()
        assert os.path.exists(os.path.join(self.tmpdir, "calibrate-attempt"))

    def test_an_attempt_older_than_a_day_lets_the_next_run_through(self):
        stamp = os.path.join(self.tmpdir, "calibrate-attempt")
        Path(stamp).write_text("")
        old = time.time() - 2 * 86400
        os.utime(stamp, (old, old))
        with (
            patch.dict(os.environ, self.env, clear=True),
            patch.object(self.mod, "log", lambda entry: None),
            patch.object(self.mod.subprocess, "Popen") as popen,
        ):
            self.mod.maybe_auto_calibrate()
        popen.assert_called_once()

    def test_a_fresh_calibrated_file_still_blocks(self):
        Path(self.mod.CALIBRATE_PATH).write_text("{}")
        assert self.run_twice().call_count == 0


class TestCeilingDocsMatchTheCode(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_a_window_trigger_never_lowers_the_configured_ceiling(self):
        with patch.dict(os.environ, {"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "150000"}):
            assert self.mod.effective_ceiling(60000, 150000) == 150000

    def test_the_doc_does_not_promise_a_ceiling_below_claude_codes_own_point(self):
        text = (DOCS_DIR / "idle-compact.md").read_text()
        assert "kept 20K below" not in text
        assert "never lowers" in text


class TestSessionSnapshot(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.mkdtemp()
        self.state = Path(self.home) / ".claude" / "context-guard"
        self.outcomes = self.state / "session-outcomes.jsonl"
        self.log = self.state / "log.jsonl"

    def stop(self, entries, session_id="s1", cwd="/work"):
        transcript = write_lines(entries)
        payload = {"transcript_path": transcript, "session_id": session_id, "cwd": cwd}
        subprocess.run(
            [sys.executable, str(HOOKS_DIR / "session-snapshot")],
            input=json.dumps(payload),
            text=True,
            capture_output=True,
            timeout=20,
            env={"HOME": self.home, "PATH": os.environ.get("PATH", "/usr/bin:/bin")},
        )

    def records(self):
        if not self.outcomes.exists():
            return []
        return [json.loads(line) for line in self.outcomes.read_text().splitlines() if line.strip()]

    def log_rows(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines() if line.strip()]

    def test_every_stop_of_one_session_keeps_one_record(self):
        for tokens in (10000, 20000, 30000):
            self.stop([usage(tokens)])
        assert len(self.records()) == 1

    def test_the_record_holds_the_latest_token_count(self):
        self.stop([usage(10000)])
        self.stop([usage(10000), usage(45000)])
        assert self.records()[0]["tokens"] == 45000

    def test_each_session_gets_its_own_record(self):
        self.stop([usage(10000)], session_id="a")
        self.stop([usage(20000)], session_id="b")
        self.stop([usage(30000)], session_id="a")
        found = {record["session_id"]: record["tokens"] for record in self.records()}
        assert found == {"a": 30000, "b": 20000}

    def test_other_records_survive_an_update(self):
        self.state.mkdir(parents=True)
        other = {"ts": 1, "tokens": 5, "compacted": True, "decision": "sent", "session_id": "z"}
        self.outcomes.write_text(json.dumps(other) + "\n")
        self.stop([usage(10000)])
        self.stop([usage(20000)])
        assert other in self.records()

    def test_only_the_first_stop_of_a_session_logs(self):
        for tokens in (10000, 20000, 30000):
            self.stop([usage(tokens)])
        recorded = [row for row in self.log_rows() if row.get("result") == "recorded"]
        assert len(recorded) == 1

    def test_the_record_is_tagged_with_its_source(self):
        self.stop([usage(10000)])
        assert self.records()[0]["source"] == "session-snapshot"

    def test_output_tokens_are_not_counted(self):
        entry = usage(
            1000, cache_creation_input_tokens=2000, cache_read_input_tokens=3000, output_tokens=9999
        )
        self.stop([entry])
        assert self.records()[0]["tokens"] == 6000

    def test_a_compact_after_the_last_usage_means_zero(self):
        self.stop([usage(90000), boundary()])
        assert self.records()[0]["tokens"] == 0

    def test_a_compact_summary_after_the_last_usage_means_zero(self):
        self.stop([usage(90000), summary()])
        assert self.records()[0]["tokens"] == 0

    def test_usage_after_a_compact_counts(self):
        self.stop([usage(90000), boundary(), summary(), usage(25000)])
        assert self.records()[0]["tokens"] == 25000

    def test_sidechain_usage_is_ignored(self):
        sidechain = {**usage(99000), "isSidechain": True}
        self.stop([usage(20000), sidechain])
        assert self.records()[0]["tokens"] == 20000

    def test_a_usage_line_deeper_than_64k_is_found(self):
        long_line = {"type": "user", "message": {"content": "z" * 200_000}}
        self.stop([usage(20000), long_line])
        assert self.records()[0]["tokens"] == 20000

    def test_two_concurrent_first_stops_of_one_session_keep_one_record(self):
        for _ in range(5):
            self.outcomes.unlink(missing_ok=True)
            procs = [self.start_stop([usage(10000)]) for _ in range(2)]
            for proc in procs:
                proc.communicate(timeout=30)
            assert len(self.records()) == 1

    def start_stop(self, entries, session_id="s1"):
        payload = {
            "transcript_path": write_lines(entries),
            "session_id": session_id,
            "cwd": "/work",
        }
        proc = subprocess.Popen(
            [sys.executable, str(HOOKS_DIR / "session-snapshot")],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            text=True,
            env={"HOME": self.home, "PATH": os.environ.get("PATH", "/usr/bin:/bin")},
        )
        proc.stdin.write(json.dumps(payload))
        proc.stdin.close()
        return proc

    def test_a_payload_without_a_session_id_writes_nothing(self):
        self.stop([usage(10000)], session_id="")
        assert self.records() == []

    def fill_outcomes(self, total_bytes):
        self.state.mkdir(parents=True, exist_ok=True)
        old = json.dumps({"ts": 1, "tokens": 5, "session_id": "old", "pad": "p" * 200})
        self.outcomes.write_text((old + "\n") * (total_bytes // (len(old) + 1) + 1))

    def test_a_large_outcomes_file_is_trimmed_before_a_new_record(self):
        self.fill_outcomes(1_200_000)
        self.stop([usage(10000)])
        assert self.outcomes.stat().st_size <= 524_288 + 1024
        assert self.records()[-1]["session_id"] == "s1"

    def test_a_large_outcomes_file_is_trimmed_when_a_record_is_replaced(self):
        self.stop([usage(10000)])
        self.fill_outcomes(1_200_000)
        self.stop([usage(10000)])
        self.stop([usage(20000)])
        assert self.outcomes.stat().st_size <= 524_288 + 1024
        assert self.records()[-1]["tokens"] == 20000

    def test_without_the_shared_modules_it_writes_nothing(self):
        lone = Path(tempfile.mkdtemp()) / "session-snapshot"
        lone.write_bytes((HOOKS_DIR / "session-snapshot").read_bytes())
        payload = {"transcript_path": write_lines([usage(10000)]), "session_id": "s1"}
        result = subprocess.run(
            [sys.executable, str(lone)],
            input=json.dumps(payload),
            text=True,
            capture_output=True,
            timeout=20,
            env={"HOME": self.home, "PATH": os.environ.get("PATH", "/usr/bin:/bin")},
        )
        assert (result.returncode, result.stdout) == (0, "")
        assert not self.outcomes.exists()

    def test_malformed_usage_counts_do_not_lose_the_record(self):
        entry = usage(1000, cache_read_input_tokens=None, cache_creation_input_tokens="x")
        self.stop([entry])
        assert self.records()[0]["tokens"] == 1000


class TestCalibrateIgnoresSnapshots(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("calibrate-thresholds")

    def snapshot(self, source="session-snapshot"):
        return {
            "ts": time.time(),
            "cwd": "/p",
            "tokens": 20000,
            "compacted": False,
            "source": source,
        }

    def decision(self, tokens):
        return {
            "ts": time.time(),
            "cwd": "/p",
            "tokens": tokens,
            "compacted": False,
            "threshold": 40000,
        }

    def test_snapshot_records_alone_calibrate_nothing(self):
        records = [self.snapshot() for _ in range(10)]
        assert self.mod.calibrate(records, previous_calibrated={}) == {}

    def test_legacy_stop_hook_records_alone_calibrate_nothing(self):
        records = [self.snapshot("stop-hook") for _ in range(10)]
        assert self.mod.calibrate(records, previous_calibrated={}) == {}

    def test_snapshots_do_not_move_the_result(self):
        decisions = [self.decision(t) for t in (50000, 55000, 60000, 90000, 100000)]
        plain = self.mod.calibrate(decisions, previous_calibrated={})["/p"]
        mixed = self.mod.calibrate(
            decisions + [self.snapshot() for _ in range(20)], previous_calibrated={}
        )["/p"]
        assert (mixed["compact_threshold"], mixed["ceiling"], mixed["session_count"]) == (
            plain["compact_threshold"],
            plain["ceiling"],
            plain["session_count"],
        )

    def test_records_without_a_token_count_are_ignored(self):
        records = [{"ts": time.time(), "cwd": "/p", "compacted": False} for _ in range(10)]
        assert self.mod.calibrate(records, previous_calibrated={}) == {}

    def test_records_with_a_non_numeric_token_count_are_ignored(self):
        records = [
            {"ts": time.time(), "cwd": "/p", "tokens": "lots", "compacted": False}
            for _ in range(10)
        ]
        assert self.mod.calibrate(records, previous_calibrated={}) == {}


if __name__ == "__main__":
    unittest.main()
