#!/usr/bin/env python3
"""Integration tests for auto-compact hook system.

Tests cover cross-hook coordination, concurrency safety, signal file
isolation, adaptive warnings, calibration,
and health dashboard functionality.
"""

import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parent))

from isolated_home import IsolatedHome

HOOKS_DIR = Path(__file__).parent.parent / "hooks"
ISOLATED_HOME = IsolatedHome()


def setUpModule():
    ISOLATED_HOME.start()


def tearDownModule():
    ISOLATED_HOME.stop()


def load_hook(name):
    """Load a hook module by filename (no .py extension)."""
    path = HOOKS_DIR / name
    spec = importlib.util.spec_from_loader(
        name,
        importlib.machinery.SourceFileLoader(name, str(path)),
    )
    mod = importlib.util.module_from_spec(spec)
    with patch.object(sys, "argv", [name]):
        spec.loader.exec_module(mod)
    return mod


class TestAdaptiveWarnings(unittest.TestCase):
    """Test Phase 2 adaptive warning generation."""

    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("ctxwarn")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.transcript = os.path.join(self.tmpdir, "transcript.jsonl")
        self.state_dir = os.path.join(self.tmpdir, "state")
        os.makedirs(self.state_dir, exist_ok=True)
        self.signals_dir = os.path.join(self.tmpdir, "signals")
        os.makedirs(self.signals_dir, exist_ok=True)
        self.mod.STATE_DIR = self.state_dir
        self.mod.SIGNALS_DIR = self.signals_dir

    def test_growth_warning_generated(self):
        # Write transcript with usage
        with open(self.transcript, "w") as f:
            f.write(
                json.dumps(
                    {"message": {"usage": {"input_tokens": 50000, "cache_read_input_tokens": 0}}}
                )
                + "\n"
            )

        state = {
            "growth_history": [
                {"ts": time.time() - 10, "tokens": 30000},
                {"ts": time.time() - 5, "tokens": 40000},
                {"ts": time.time(), "tokens": 50000},
            ],
            "warning_cooldowns": {},
        }

        warnings = self.mod.build_adaptive_warnings(50000, 0, state, self.transcript)
        growth_warnings = [w for w in warnings if "Growth rate" in w]
        assert len(growth_warnings) > 0

    def test_cooldown_prevents_repeat(self):
        with open(self.transcript, "w") as f:
            f.write(
                json.dumps(
                    {"message": {"usage": {"input_tokens": 70000, "cache_read_input_tokens": 0}}}
                )
                + "\n"
            )

        # Write cooldowns to the actual state file (build_adaptive_warnings reads from disk)
        sf = self.mod.state_file(self.transcript)
        full_state = self.mod.load_scan_state(sf)
        full_state["warning_cooldowns"] = {
            "size": time.time(),
            "growth": time.time(),
            "compaction": time.time(),
        }
        self.mod.save_scan_state(sf, full_state)

        state = {"growth_history": [], "warning_cooldowns": full_state["warning_cooldowns"]}

        warnings = self.mod.build_adaptive_warnings(70000, 0, state, self.transcript)
        # All categories should be suppressed by cooldown
        assert len(warnings) == 0


class TestCalibrationScript(unittest.TestCase):
    """Test cross-session threshold calibration."""

    def test_calibration_with_sufficient_data(self):
        tmpdir = tempfile.mkdtemp()
        outcomes_path = os.path.join(tmpdir, "session-outcomes.jsonl")
        calibrated_path = os.path.join(tmpdir, "calibrated_thresholds.json")

        # Write 10 session outcomes for one project
        with open(outcomes_path, "w") as f:
            for i in range(10):
                record = {
                    "ts": time.time() - (i * 3600),
                    "tokens": 40000 + (i * 5000),
                    "compacted": i % 3 == 0,
                    "score": 50 + i,
                    "cwd": "/test/project",
                }
                f.write(json.dumps(record) + "\n")

        subprocess.run(
            [sys.executable, str(HOOKS_DIR / "calibrate-thresholds"), "--dry-run"],
            capture_output=True,
            text=True,
            timeout=10,
        )
        # Script uses hardcoded paths; test via direct import instead
        spec = importlib.util.spec_from_loader(
            "calibrate",
            importlib.machinery.SourceFileLoader(
                "calibrate", str(HOOKS_DIR / "calibrate-thresholds")
            ),
        )
        mod = importlib.util.module_from_spec(spec)
        with patch.object(sys, "argv", ["calibrate-thresholds"]):
            spec.loader.exec_module(mod)

        mod.OUTCOMES_PATH = outcomes_path
        mod.CALIBRATED_PATH = calibrated_path

        outcomes = mod.load_outcomes()
        assert len(outcomes) == 10

        calibrated = mod.calibrate(outcomes)
        assert "/test/project" in calibrated
        assert "compact_threshold" in calibrated["/test/project"]
        assert "ceiling" in calibrated["/test/project"]
        assert calibrated["/test/project"]["compact_threshold"] > 0

    def test_calibration_insufficient_data(self):
        tmpdir = tempfile.mkdtemp()
        outcomes_path = os.path.join(tmpdir, "session-outcomes.jsonl")

        with open(outcomes_path, "w") as f:
            f.write(json.dumps({"ts": time.time(), "tokens": 50000, "cwd": "/sparse"}) + "\n")

        spec = importlib.util.spec_from_loader(
            "calibrate",
            importlib.machinery.SourceFileLoader(
                "calibrate", str(HOOKS_DIR / "calibrate-thresholds")
            ),
        )
        mod = importlib.util.module_from_spec(spec)
        with patch.object(sys, "argv", ["calibrate-thresholds"]):
            spec.loader.exec_module(mod)

        mod.OUTCOMES_PATH = outcomes_path
        outcomes = mod.load_outcomes()
        calibrated = mod.calibrate(outcomes)
        assert len(calibrated) == 0


class TestHealthDashboard(unittest.TestCase):
    """Test health dashboard report generation."""

    def test_report_generation_with_data(self):
        tmpdir = tempfile.mkdtemp()
        log_path = os.path.join(tmpdir, "log.jsonl")
        signals_dir = os.path.join(tmpdir, "signals")
        os.makedirs(signals_dir)
        outcomes_path = os.path.join(tmpdir, "session-outcomes.jsonl")

        # Write sample log entries
        with open(log_path, "w") as f:
            for i in range(20):
                entry = {
                    "ts": time.time() - (i * 300),
                    "hook": "idle-compact",
                    "result": "skipped" if i % 3 else "needs-compact",
                    "would_compact": i % 3 == 0,
                    "elapsed_ms": 50 + i * 5,
                }
                f.write(json.dumps(entry) + "\n")

        # Write sample signal
        with open(os.path.join(signals_dir, "ctxwarn.json"), "w") as f:
            json.dump({"ts": time.time()}, f)

        # Write sample outcome
        with open(outcomes_path, "w") as f:
            f.write(
                json.dumps({"ts": time.time(), "tokens": 55000, "compacted": True, "cwd": "/test"})
                + "\n"
            )

        spec = importlib.util.spec_from_loader(
            "dashboard",
            importlib.machinery.SourceFileLoader("dashboard", str(HOOKS_DIR / "health-dashboard")),
        )
        mod = importlib.util.module_from_spec(spec)
        with patch.object(sys, "argv", ["health-dashboard"]):
            spec.loader.exec_module(mod)

        mod.LOG_PATH = log_path
        mod.SIGNALS_DIR = signals_dir
        mod.OUTCOMES_PATH = outcomes_path

        report = mod.generate_report(7)
        assert "hooks" in report
        assert "idle-compact" in report["hooks"]
        assert report["log_entries"] == 20
        assert "signal_staleness" in report
        assert "sessions" in report
        assert report["sessions"]["total_sessions"] == 1

    def test_report_handles_empty_data(self):
        tmpdir = tempfile.mkdtemp()
        log_path = os.path.join(tmpdir, "log.jsonl")
        signals_dir = os.path.join(tmpdir, "signals")
        os.makedirs(signals_dir)
        outcomes_path = os.path.join(tmpdir, "session-outcomes.jsonl")

        # Create empty files
        open(log_path, "w").close()
        open(outcomes_path, "w").close()

        spec = importlib.util.spec_from_loader(
            "dashboard",
            importlib.machinery.SourceFileLoader("dashboard", str(HOOKS_DIR / "health-dashboard")),
        )
        mod = importlib.util.module_from_spec(spec)
        with patch.object(sys, "argv", ["health-dashboard"]):
            spec.loader.exec_module(mod)

        mod.LOG_PATH = log_path
        mod.SIGNALS_DIR = signals_dir
        mod.OUTCOMES_PATH = outcomes_path

        report = mod.generate_report(7)
        assert report["log_entries"] == 0
        assert report["sessions"]["total_sessions"] == 0


def load_dashboard():
    spec = importlib.util.spec_from_loader(
        "dashboard",
        importlib.machinery.SourceFileLoader("dashboard", str(HOOKS_DIR / "health-dashboard")),
    )
    mod = importlib.util.module_from_spec(spec)
    with patch.object(sys, "argv", ["health-dashboard"]):
        spec.loader.exec_module(mod)
    return mod


class TestDashboardCompiledHooks(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home, True)
        self.mod = load_dashboard()
        self.mod.BIN_DIR = str(self.home / "bin")
        self.mod.SETTINGS_PATH = str(self.home / "settings.json")
        self.mod.RUST_KEY_PATH = str(self.home / "rust-binaries.key")
        self.mod.LOG_PATH = str(self.home / "log.jsonl")
        os.makedirs(self.mod.BIN_DIR)

    def place_binary(self, name):
        path = Path(self.mod.BIN_DIR) / name
        path.write_text("#!/bin/sh\n")
        path.chmod(0o755)

    def test_a_hook_with_a_binary_runs_as_rust_and_the_rest_as_python(self):
        self.place_binary("bash-budget")
        Path(self.mod.RUST_KEY_PATH).write_text("abc123\n")
        with patch.dict(os.environ, {"CTX_GUARD_COMPILED": ""}):
            summary = self.mod.compiled_summary()
        assert summary["key"] == "abc123"
        assert not summary["switched_off"]
        assert summary["hooks"]["bash-budget"] == "rust"
        assert summary["hooks"]["ctxwarn"] == "python (no binary)"

    def test_the_off_switch_in_settings_makes_every_hook_python(self):
        self.place_binary("bash-budget")
        Path(self.mod.SETTINGS_PATH).write_text(json.dumps({"env": {"CTX_GUARD_COMPILED": "off"}}))
        summary = self.mod.compiled_summary()
        assert summary["switched_off"]
        assert set(summary["hooks"].values()) == {"python (CTX_GUARD_COMPILED=off)"}

    def test_only_the_exact_word_off_switches_like_the_hook_command(self):
        for value, off in (("off", True), ("OFF", False), (" off", False), ("", False)):
            with self.subTest(value=value):
                Path(self.mod.SETTINGS_PATH).write_text(
                    json.dumps({"env": {"CTX_GUARD_COMPILED": value}})
                )
                with patch.dict(os.environ, {"CTX_GUARD_COMPILED": "off"}):
                    assert self.mod.compiled_summary()["switched_off"] == off

    def test_without_a_settings_value_the_shell_decides_and_is_named(self):
        with patch.dict(os.environ, {"CTX_GUARD_COMPILED": "off"}):
            summary = self.mod.compiled_summary()
        assert (summary["switched_off"], summary["switch_source"]) == (True, "this shell")

    def test_a_broken_settings_file_does_not_stop_the_report(self):
        Path(self.mod.SETTINGS_PATH).write_text("{not json")
        with patch.dict(os.environ, {"CTX_GUARD_COMPILED": ""}):
            assert not self.mod.compiled_summary()["switched_off"]

    def test_each_hook_reports_its_error_rate(self):
        rows = [{"ts": time.time(), "hook": "ctxwarn", "result": "ok"}] * 3
        rows.append(
            {"ts": time.time(), "hook": "ctxwarn", "event": "crash_error", "result": "error"}
        )
        Path(self.mod.LOG_PATH).write_text("".join(json.dumps(row) + "\n" for row in rows))
        self.mod.SIGNALS_DIR = str(self.home / "signals")
        self.mod.OUTCOMES_PATH = str(self.home / "outcomes.jsonl")
        report = self.mod.generate_report(7)
        assert report["hooks"]["ctxwarn"]["error_rate"] == 0.25
        assert "compiled" in report


class TestDashboardIdleCompactSends(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home, True)
        self.mod = load_dashboard()
        self.mod.LOG_PATH = str(self.home / "log.jsonl")
        self.mod.SIGNALS_DIR = str(self.home / "signals")
        self.mod.OUTCOMES_PATH = str(self.home / "outcomes.jsonl")
        self.now = time.time()

    def write_log(self, rows):
        Path(self.mod.LOG_PATH).write_text("".join(json.dumps(row) + "\n" for row in rows))

    def row(self, result, ago=0, **fields):
        return {"ts": self.now - ago, "hook": "idle-compact", "result": result, **fields}

    def sends(self, days=7):
        return self.mod.generate_report(days)["idle_compact_sends"]

    def test_results_are_counted_and_decision_time_lines_are_ignored(self):
        self.write_log(
            [
                self.row("sent", session_id="a"),
                self.row("compact-confirmed", session_id="a"),
                self.row("compact-missed"),
                self.row("compact-unconfirmed"),
                self.row("session-gone"),
                self.row("paused"),
                self.row("paused-after-misses"),
                self.row("would-send"),
                self.row("needs-compact"),
                self.row("queued"),
                self.row("skipped"),
                self.row("brand-new-result"),
                {"ts": self.now, "hook": "ctxwarn", "result": "sent"},
            ]
        )
        results = self.sends()["results"]
        assert results["sent"] == 1
        assert results["compact-confirmed"] == 1
        assert results["paused"] == 1
        assert results["would-send"] == 1
        assert results["other"] == 1

    def test_confirm_rate_and_times_pair_sent_with_confirmed_by_session(self):
        self.write_log(
            [
                self.row("sent", ago=100, session_id="a"),
                self.row("compact-confirmed", ago=90, session_id="a"),
                self.row("sent", ago=200, session_id="b"),
                self.row("compact-confirmed", ago=170, session_id="b"),
                self.row("sent", ago=50, session_id="c"),
                self.row("compact-missed", ago=0, session_id="c"),
                self.row("sent", ago=40, session_id="d"),
            ]
        )
        sends = self.sends()
        assert sends["confirm_rate"] == 0.5
        assert sends["median_seconds_to_confirm"] == 20.0
        assert sends["max_seconds_to_confirm"] == 30.0

    def test_no_sends_gives_no_rate_and_no_times(self):
        self.write_log([])
        sends = self.sends()
        assert sends["confirm_rate"] is None
        assert sends["max_seconds_to_confirm"] is None
        assert sends["note"] is None

    def test_refusals_are_split_by_failed_check_with_top_busy_matches(self):
        self.write_log(
            [
                self.row("screen-not-safe", failed_check="background-work", busy_match="1 shell")
                for _ in range(3)
            ]
            + [self.row("screen-not-safe", failed_check="background-work", busy_match="2 agents")]
            + [
                self.row("screen-not-safe", failed_check="dialog"),
                self.row("screen-not-safe", failed_check="prompt-not-empty"),
            ]
        )
        sends = self.sends()
        assert sends["refusal_reasons"] == {
            "background-work": 4,
            "dialog": 1,
            "prompt-not-empty": 1,
        }
        assert sends["top_busy_matches"][0] == {"text": "1 shell", "count": 3}

    def test_zero_sends_with_refusals_names_the_biggest_reason(self):
        self.write_log(
            [self.row("screen-not-safe", failed_check="background-work") for _ in range(5)]
        )
        note = self.sends()["note"]
        assert "No compact was sent" in note
        assert "background-work (5 of 5)" in note

    def test_a_send_removes_the_note(self):
        self.write_log(
            [self.row("sent", session_id="a"), self.row("screen-not-safe", failed_check="dialog")]
        )
        assert self.sends()["note"] is None

    def test_worker_errors_come_from_outcomes_in_the_window(self):
        rows = [
            {"ts": self.now, "decision": "worker-error"},
            {"ts": self.now, "decision": "worker-error-after-send"},
            {"ts": self.now, "decision": "worker-error-after-send"},
            {"ts": self.now - 30 * 86400, "decision": "worker-error"},
        ]
        Path(self.mod.OUTCOMES_PATH).write_text("".join(json.dumps(r) + "\n" for r in rows))
        self.write_log([])
        assert self.sends()["worker_errors"] == {"worker-error": 1, "worker-error-after-send": 2}

    def test_old_log_lines_fall_outside_the_window(self):
        self.write_log([self.row("sent", ago=10 * 86400, session_id="a")])
        assert self.sends(days=7)["results"]["sent"] == 0

    def test_bad_ts_and_non_dict_lines_are_skipped_in_both_files(self):
        Path(self.mod.LOG_PATH).write_text(
            "\n".join(
                [
                    json.dumps({"ts": "x", "hook": "idle-compact", "result": "sent"}),
                    json.dumps({"ts": None, "hook": "idle-compact", "result": "sent"}),
                    json.dumps({"ts": True, "hook": "idle-compact", "result": "sent"}),
                    json.dumps([1, 2]),
                    "not json",
                    "",
                    json.dumps(self.row("sent", session_id="a")),
                ]
            )
            + "\n"
        )
        Path(self.mod.OUTCOMES_PATH).write_text(
            "\n".join(
                [
                    json.dumps({"ts": None, "decision": "worker-error"}),
                    json.dumps({"ts": "x", "decision": "worker-error"}),
                    json.dumps("text"),
                    "",
                    "{broken",
                    json.dumps({"ts": self.now, "decision": "worker-error"}),
                ]
            )
            + "\n"
        )
        sends = self.sends()
        assert sends["results"]["sent"] == 1
        assert sends["worker_errors"]["worker-error"] == 1

    def test_a_sent_without_confirm_then_a_later_sent_and_confirm_pairs_the_later_one(self):
        self.write_log(
            [
                self.row("sent", ago=500, session_id="a"),
                self.row("sent", ago=100, session_id="a"),
                self.row("compact-confirmed", ago=60, session_id="a"),
            ]
        )
        sends = self.sends()
        assert sends["confirm_rate"] == 0.5
        assert sends["max_seconds_to_confirm"] == 40.0

    def test_a_confirm_whose_sent_is_outside_the_window_is_not_counted(self):
        self.write_log(
            [
                self.row("sent", ago=10 * 86400, session_id="a"),
                self.row("compact-confirmed", ago=60, session_id="a"),
                self.row("sent", ago=100, session_id="b"),
            ]
        )
        sends = self.sends()
        assert sends["results"]["sent"] == 1
        assert sends["confirm_rate"] == 0.0
        assert sends["max_seconds_to_confirm"] is None

    def test_paused_after_misses_counts_only_the_worker_line(self):
        self.write_log(
            [
                self.row("paused-after-misses", until=1),
                self.row("paused-after-misses", until=1),
                self.row("paused-after-misses", tty="/dev/ttys001", session_id="a", until=1),
            ]
        )
        assert self.sends()["results"]["paused-after-misses"] == 1

    def test_unknown_results_are_listed_by_text_most_common_first(self):
        self.write_log(
            [self.row("osascript-weird")] * 3
            + [self.row("odd")]
            + [self.row("a")]
            + [self.row("b")]
        )
        sends = self.sends()
        assert sends["results"]["other"] == 6
        assert sends["top_other_results"] == [
            {"text": "osascript-weird", "count": 3},
            {"text": "a", "count": 1},
            {"text": "b", "count": 1},
        ]

    def test_json_output_has_the_documented_shape(self):
        self.write_log([self.row("sent", session_id="a")])
        sends = json.loads(json.dumps(self.mod.generate_report(7)))["idle_compact_sends"]
        assert set(sends) == {
            "results",
            "worker_errors",
            "refusal_reasons",
            "top_busy_matches",
            "top_other_results",
            "confirm_rate",
            "median_seconds_to_confirm",
            "max_seconds_to_confirm",
            "note",
        }
        assert set(sends["worker_errors"]) == {"worker-error", "worker-error-after-send"}
        assert "other" in sends["results"]

    def test_text_report_prints_the_section(self):
        self.write_log(
            [self.row("screen-not-safe", failed_check="background-work", busy_match="1 shell")]
        )
        output = io.StringIO()
        with redirect_stdout(output):
            self.mod.print_text_report(self.mod.generate_report(7))
        text = output.getvalue()
        assert "--- Idle-Compact Sends ---" in text
        assert "Refused (background-work): 1" in text
        assert "Confirm rate: n/a (nothing sent)" in text
        assert "No compact was sent, but the screen check refused 1 time" in text


class TestSessionOutcomeTracking(unittest.TestCase):
    """Test session outcome recording."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_record_session_outcome(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.SESSION_OUTCOMES_PATH = os.path.join(tmpdir, "outcomes.jsonl")

        self.mod.record_session_outcome(55000, True)

        with open(self.mod.SESSION_OUTCOMES_PATH) as f:
            record = json.loads(f.readline())

        assert record["tokens"] == 55000
        assert record["compacted"]
        assert "score" not in record
        assert "ts" in record
        assert "cwd" in record

    def run_idle_prompt(self, needs):
        tmpdir = tempfile.mkdtemp()
        self.mod.SESSION_OUTCOMES_PATH = os.path.join(tmpdir, "outcomes.jsonl")
        queued = []
        payload = {"notification_type": "idle_prompt", "session_id": "s1", "cwd": tmpdir}
        with (
            patch.object(self.mod, "log", lambda entry: None),
            patch.object(self.mod, "measure_regret", lambda *a: None),
            patch.object(self.mod, "maybe_auto_calibrate", lambda: None),
            patch.object(self.mod, "needs_compact", lambda p: needs),
            patch.object(self.mod, "queue_compact", lambda p, kw: queued.append(kw)),
        ):
            self.mod.run(payload)
        with open(self.mod.SESSION_OUTCOMES_PATH) as f:
            return json.loads(f.readline()), queued

    def test_idle_prompt_skip_records_outcome(self):
        record, queued = self.run_idle_prompt(needs=False)
        assert not record["compacted"]
        assert record["session_id"] == "s1"
        assert queued == []

    def test_idle_prompt_compact_records_outcome_and_queues(self):
        record, queued = self.run_idle_prompt(needs=True)
        assert record["compacted"] is None
        assert len(queued) == 1
        assert "tokens" in queued[0]

    def test_record_outcome_fail_open(self):
        """Should not raise even with invalid path."""
        self.mod.SESSION_OUTCOMES_PATH = "/nonexistent/dir/outcomes.jsonl"
        # Should not raise
        self.mod.record_session_outcome(50000, False)


class TestFailingHookAnomaly(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("health-dashboard")

    def failing(self, entries):
        return [a for a in self.mod.detect_anomalies(entries) if a["type"] == "hook_failing"]

    def test_crash_after_each_decision_is_flagged(self):
        entries = []
        for _ in range(4):
            entries += [
                {"hook": "idle-compact", "result": "skipped"},
                {"hook": "idle-compact", "result": "error", "error": "boom"},
            ]
        found = self.failing(entries)
        assert len(found) == 1
        assert "idle-compact" in found[0]["description"]
        assert "boom" in found[0]["description"]

    def test_old_errors_outside_the_window_are_not_flagged(self):
        entries = [{"hook": "bash-budget", "event": "bash_error", "error": "x"}] * 3
        entries += [{"hook": "bash-budget", "event": "bash_spill"}] * 10
        assert self.failing(entries) == []

    def test_two_errors_are_not_flagged(self):
        entries = [{"hook": "output-budget", "event": "mcp_error"}] * 2
        assert self.failing(entries) == []


class TestCalibrationChangeLog(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("calibrate-thresholds")

    def test_only_moved_values_are_reported(self):
        before = {
            "/p": {
                "compact_threshold": 150000,
                "ceiling": 200000,
                "session_count": 4,
                "calibrated_at": 1,
            }
        }
        after = {
            "/p": {
                "compact_threshold": 160000,
                "ceiling": 200000,
                "session_count": 5,
                "calibrated_at": 2,
            }
        }
        assert self.mod.changed_values(before, after) == {
            "/p": {"compact_threshold": [150000, 160000]}
        }

    def test_counts_alone_are_not_reported(self):
        before = {
            "/p": {"compact_threshold": 1, "ceiling": 2, "median_tokens": 3, "session_count": 4}
        }
        after = {
            "/p": {"compact_threshold": 1, "ceiling": 2, "median_tokens": 9, "session_count": 5}
        }
        assert self.mod.changed_values(before, after) == {}

    def test_new_project_is_reported(self):
        assert self.mod.changed_values({}, {"/q": {"ceiling": 1}}) == {"/q": {"ceiling": [None, 1]}}

    def test_changes_are_written_to_the_log(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.LOG_PATH = os.path.join(tmpdir, "log.jsonl")
        self.mod.log_changes({"/p": {"ceiling": [1, 2]}})
        with open(self.mod.LOG_PATH) as f:
            record = json.loads(f.readline())
        assert record["event"] == "calibrated"
        assert record["changes"] == {"/p": {"ceiling": [1, 2]}}


class TestCalibrationIgnoresNonDecisions(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("calibrate-thresholds")

    def record(self, tokens, decision=None):
        found = {
            "ts": time.time(),
            "tokens": tokens,
            "compacted": False,
            "cwd": "/p",
            "threshold": 60000,
        }
        if decision:
            found["decision"] = decision
        return found

    def threshold_for(self, outcomes):
        return self.mod.calibrate(outcomes, {})["/p"]["compact_threshold"]

    def test_shadow_misses_and_pauses_do_not_push_the_threshold_up(self):
        base = [self.record(100000) for _ in range(5)]
        noise = [
            self.record(300000, d)
            for d in ("would-send", "compact-missed", "paused-after-misses", "worker-error") * 3
        ]
        assert self.threshold_for(base + noise) == self.threshold_for(base)

    def test_every_non_decision_outcome_is_ignored_when_the_session_did_not_compact(self):
        base = [self.record(100000) for _ in range(5)]
        for decision in sorted(self.mod.NOT_A_DECISION):
            noise = [self.record(300000, decision) for _ in range(10)]
            assert self.threshold_for(base + noise) == self.threshold_for(base), decision

    def test_unconfirmed_and_after_send_outcomes_are_not_decisions(self):
        for decision in (
            "compact-unconfirmed",
            "worker-error-after-send",
            "worker-error",
            "worker-lost",
        ):
            assert decision in self.mod.NOT_A_DECISION

    def test_a_sent_but_unconfirmed_compact_does_not_move_the_threshold(self):
        base = [self.record(100000) for _ in range(5)]
        sent = [
            {**self.record(300000, "worker-error-after-send"), "compacted": True} for _ in range(10)
        ]
        assert self.threshold_for(base + sent) == self.threshold_for(base)

    def test_worker_errors_do_not_push_the_threshold_up(self):
        base = [self.record(100000) for _ in range(5)]
        errors = [self.record(300000, "worker-error") for _ in range(20)]
        assert self.threshold_for(base + errors) == self.threshold_for(base)

    def test_lost_workers_do_not_push_the_threshold_up(self):
        base = [self.record(100000) for _ in range(5)]
        lost = [self.record(300000, "worker-lost") for _ in range(20)]
        assert self.threshold_for(base + lost) == self.threshold_for(base)

    def test_screen_not_safe_still_counts(self):
        base = [self.record(100000) for _ in range(5)]
        unsafe = [self.record(300000, "screen-not-safe") for _ in range(20)]
        assert self.threshold_for(base + unsafe) > self.threshold_for(base)


class TestAutoCalibrateSwitch(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_off_switch_never_starts_the_calibrator(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.SESSION_OUTCOMES_PATH = os.path.join(tmpdir, "outcomes.jsonl")
        self.mod.CALIBRATE_PATH = os.path.join(tmpdir, "calibrated.json")
        with open(self.mod.SESSION_OUTCOMES_PATH, "w") as f:
            for _ in range(10):
                f.write(json.dumps({"ts": time.time()}) + "\n")
        with (
            patch.dict(os.environ, {"IDLE_COMPACT_AUTO_CALIBRATE": "off"}),
            patch.object(self.mod.subprocess, "Popen") as popen,
        ):
            self.mod.maybe_auto_calibrate()
        popen.assert_not_called()

    def test_calibrator_starts_when_switch_is_unset(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.SESSION_OUTCOMES_PATH = os.path.join(tmpdir, "outcomes.jsonl")
        self.mod.CALIBRATE_PATH = os.path.join(tmpdir, "calibrated.json")
        with open(self.mod.SESSION_OUTCOMES_PATH, "w") as f:
            for _ in range(10):
                f.write(json.dumps({"ts": time.time()}) + "\n")
        env = {k: v for k, v in os.environ.items() if k != "IDLE_COMPACT_AUTO_CALIBRATE"}
        with (
            patch.dict(os.environ, env, clear=True),
            patch.object(self.mod, "log", lambda entry: None),
            patch.object(self.mod.subprocess, "Popen") as popen,
        ):
            self.mod.maybe_auto_calibrate()
        popen.assert_called_once()


class TestHealthDashboardRapidRecompact(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        spec = importlib.util.spec_from_loader(
            "dashboard",
            importlib.machinery.SourceFileLoader("dashboard", str(HOOKS_DIR / "health-dashboard")),
        )
        cls.mod = importlib.util.module_from_spec(spec)
        with patch.object(sys, "argv", ["health-dashboard"]):
            spec.loader.exec_module(cls.mod)

    def sent(self, ts, session_id):
        return {"ts": ts, "hook": "idle-compact", "result": "sent", "session_id": session_id}

    def test_needs_compact_is_not_a_compact(self):
        entries = [
            {"ts": 1000, "result": "needs-compact", "session_id": "a"},
            {"ts": 1100, "result": "needs-compact", "session_id": "a"},
        ]
        assert self.mod.count_rapid_compacts(entries) == 0

    def test_compacts_in_different_sessions_do_not_count(self):
        entries = [self.sent(1000, "a"), self.sent(1100, "b")]
        assert self.mod.count_rapid_compacts(entries) == 0

    def test_two_sent_compacts_in_one_session_count_once(self):
        entries = [self.sent(1100, "a"), self.sent(1000, "a"), self.sent(5000, "a")]
        assert self.mod.count_rapid_compacts(entries) == 1

    def test_entries_without_session_id_group_by_tty(self):
        entries = [
            {"ts": 1000, "result": "sent", "tty": "/dev/ttys1"},
            {"ts": 1200, "result": "sent", "tty": "/dev/ttys1"},
            {"ts": 1300, "result": "sent", "tty": "/dev/ttys2"},
        ]
        assert self.mod.count_rapid_compacts(entries) == 1

    def test_anomaly_reported_only_for_real_rapid_compacts(self):
        entries = [self.sent(1000, "a"), self.sent(1100, "a")]
        types = [a["type"] for a in self.mod.detect_anomalies(entries)]
        assert "rapid_recompact" in types
        assert "rapid_recompact" not in [
            a["type"] for a in self.mod.detect_anomalies([self.sent(1, "a")])
        ]

    def test_prompt_refusals_warn_only_while_suggestions_are_on(self):
        refusal = {
            "hook": "idle-compact",
            "result": "screen-not-safe",
            "failed_check": "prompt-not-empty",
        }
        entries = [
            refusal,
            refusal,
            {"hook": "idle-compact", "result": "screen-not-safe", "failed_check": "dialog"},
        ]
        [warning] = self.mod.prompt_suggestion_anomalies(entries, suggestions_off=False)
        assert warning["type"] == "prompt_suggestions_on"
        assert warning["count"] == 2
        assert self.mod.prompt_suggestion_anomalies(entries, suggestions_off=True) == []
        assert self.mod.prompt_suggestion_anomalies(entries[2:], suggestions_off=False) == []
