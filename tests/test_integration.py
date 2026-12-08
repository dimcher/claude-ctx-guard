#!/usr/bin/env python3
"""Integration tests for auto-compact hook system.

Tests cover cross-hook coordination, concurrency safety, signal file
isolation, adaptive warnings, calibration,
and health dashboard functionality.
"""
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

from isolated_home import IsolatedHome  # noqa: E402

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
            f.write(json.dumps({
                "message": {"usage": {"input_tokens": 50000, "cache_read_input_tokens": 0}}
            }) + "\n")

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
        self.assertTrue(len(growth_warnings) > 0)

    def test_cooldown_prevents_repeat(self):
        with open(self.transcript, "w") as f:
            f.write(json.dumps({
                "message": {"usage": {"input_tokens": 70000, "cache_read_input_tokens": 0}}
            }) + "\n")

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
        self.assertEqual(len(warnings), 0)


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

        result = subprocess.run(
            [sys.executable, str(HOOKS_DIR / "calibrate-thresholds"), "--dry-run"],
            capture_output=True, text=True, timeout=10,
        )
        # Script uses hardcoded paths; test via direct import instead
        spec = importlib.util.spec_from_loader(
            "calibrate",
            importlib.machinery.SourceFileLoader("calibrate", str(HOOKS_DIR / "calibrate-thresholds")),
        )
        mod = importlib.util.module_from_spec(spec)
        with patch.object(sys, "argv", ["calibrate-thresholds"]):
            spec.loader.exec_module(mod)

        mod.OUTCOMES_PATH = outcomes_path
        mod.CALIBRATED_PATH = calibrated_path

        outcomes = mod.load_outcomes()
        self.assertEqual(len(outcomes), 10)

        calibrated = mod.calibrate(outcomes)
        self.assertIn("/test/project", calibrated)
        self.assertIn("compact_threshold", calibrated["/test/project"])
        self.assertIn("ceiling", calibrated["/test/project"])
        self.assertGreater(calibrated["/test/project"]["compact_threshold"], 0)

    def test_calibration_insufficient_data(self):
        tmpdir = tempfile.mkdtemp()
        outcomes_path = os.path.join(tmpdir, "session-outcomes.jsonl")

        with open(outcomes_path, "w") as f:
            f.write(json.dumps({"ts": time.time(), "tokens": 50000, "cwd": "/sparse"}) + "\n")

        spec = importlib.util.spec_from_loader(
            "calibrate",
            importlib.machinery.SourceFileLoader("calibrate", str(HOOKS_DIR / "calibrate-thresholds")),
        )
        mod = importlib.util.module_from_spec(spec)
        with patch.object(sys, "argv", ["calibrate-thresholds"]):
            spec.loader.exec_module(mod)

        mod.OUTCOMES_PATH = outcomes_path
        outcomes = mod.load_outcomes()
        calibrated = mod.calibrate(outcomes)
        self.assertEqual(len(calibrated), 0)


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
            f.write(json.dumps({
                "ts": time.time(), "tokens": 55000,
                "compacted": True, "cwd": "/test"
            }) + "\n")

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
        self.assertIn("hooks", report)
        self.assertIn("idle-compact", report["hooks"])
        self.assertEqual(report["log_entries"], 20)
        self.assertIn("signal_staleness", report)
        self.assertIn("sessions", report)
        self.assertEqual(report["sessions"]["total_sessions"], 1)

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
        self.assertEqual(report["log_entries"], 0)
        self.assertEqual(report["sessions"]["total_sessions"], 0)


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

        self.assertEqual(record["tokens"], 55000)
        self.assertTrue(record["compacted"])
        self.assertNotIn("score", record)
        self.assertIn("ts", record)
        self.assertIn("cwd", record)

    def test_record_outcome_fail_open(self):
        """Should not raise even with invalid path."""
        self.mod.SESSION_OUTCOMES_PATH = "/nonexistent/dir/outcomes.jsonl"
        # Should not raise
        self.mod.record_session_outcome(50000, False)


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
        entries = [{"ts": 1000, "result": "needs-compact", "session_id": "a"},
                   {"ts": 1100, "result": "needs-compact", "session_id": "a"}]
        self.assertEqual(self.mod.count_rapid_compacts(entries), 0)

    def test_compacts_in_different_sessions_do_not_count(self):
        entries = [self.sent(1000, "a"), self.sent(1100, "b")]
        self.assertEqual(self.mod.count_rapid_compacts(entries), 0)

    def test_two_sent_compacts_in_one_session_count_once(self):
        entries = [self.sent(1100, "a"), self.sent(1000, "a"), self.sent(5000, "a")]
        self.assertEqual(self.mod.count_rapid_compacts(entries), 1)

    def test_entries_without_session_id_group_by_tty(self):
        entries = [{"ts": 1000, "result": "sent", "tty": "/dev/ttys1"},
                   {"ts": 1200, "result": "sent", "tty": "/dev/ttys1"},
                   {"ts": 1300, "result": "sent", "tty": "/dev/ttys2"}]
        self.assertEqual(self.mod.count_rapid_compacts(entries), 1)

    def test_anomaly_reported_only_for_real_rapid_compacts(self):
        entries = [self.sent(1000, "a"), self.sent(1100, "a")]
        types = [a["type"] for a in self.mod.detect_anomalies(entries)]
        self.assertIn("rapid_recompact", types)
        self.assertNotIn("rapid_recompact", [a["type"] for a in self.mod.detect_anomalies([self.sent(1, "a")])])
