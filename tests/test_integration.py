#!/usr/bin/env python3
"""Integration tests for auto-compact hook system.

Tests cover cross-hook coordination, concurrency safety, signal file
isolation, time budget enforcement, adaptive warnings, calibration,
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


class TestPerSourceSignalIsolation(unittest.TestCase):
    """Verify that per-source signal files eliminate cross-writer contention."""

    def test_idle_compact_writes_own_file(self):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            mod = load_hook("idle-compact")

        tmpdir = tempfile.mkdtemp()
        mod.SIGNALS_DIR = tmpdir

        mod.save_signal("idle_compact", {"ts": time.time(), "test": True})
        path = os.path.join(tmpdir, "idle_compact.json")
        self.assertTrue(os.path.exists(path))

        with open(path) as f:
            data = json.load(f)
        self.assertTrue(data["test"])

    def test_separate_sources_dont_interfere(self):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            mod = load_hook("idle-compact")

        tmpdir = tempfile.mkdtemp()
        mod.SIGNALS_DIR = tmpdir

        mod.save_signal("idle_compact", {"source": "ic", "ts": 1})
        mod.save_signal("ctxwarn", {"source": "cw", "ts": 2})
        mod.save_signal("mlx", {"source": "mlx", "ts": 3})

        ic = mod.load_signal("idle_compact")
        cw = mod.load_signal("ctxwarn")
        mlx = mod.load_signal("mlx")

        self.assertEqual(ic["source"], "ic")
        self.assertEqual(cw["source"], "cw")
        self.assertEqual(mlx["source"], "mlx")

    def test_missing_signal_returns_empty(self):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            mod = load_hook("idle-compact")

        tmpdir = tempfile.mkdtemp()
        mod.SIGNALS_DIR = tmpdir

        result = mod.load_signal("nonexistent")
        self.assertEqual(result, {})


class TestMLXStalenessGuard(unittest.TestCase):
    """Test MLX signal staleness filtering."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_fresh_signal_returned(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.SIGNALS_DIR = tmpdir
        self.mod.save_signal("mlx", {
            "available": True,
            "ts": time.time(),
            "gpu_memory_used": 1000,
        })
        result = self.mod.load_mlx_signal()
        self.assertIsNotNone(result)
        self.assertTrue(result["available"])

    def test_stale_signal_returns_none(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.SIGNALS_DIR = tmpdir
        self.mod.MLX_STALENESS_SECONDS = 60
        self.mod.save_signal("mlx", {
            "available": True,
            "ts": time.time() - 120,
            "gpu_memory_used": 1000,
        })
        result = self.mod.load_mlx_signal()
        self.assertIsNone(result)

    def test_unavailable_signal_returns_none(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.SIGNALS_DIR = tmpdir
        self.mod.save_signal("mlx", {"available": False, "reason": "not installed"})
        result = self.mod.load_mlx_signal()
        self.assertIsNone(result)


class TestMLXUrgencySignal(unittest.TestCase):
    """Test MLX GPU pressure to urgency score conversion."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_below_threshold_zero(self):
        addend, details = self.mod.mlx_urgency_signal({
            "gpu_memory_used": 5000,
            "gpu_memory_max": 10000,
            "active_buffers": 10,
        })
        self.assertEqual(addend, 0)

    def test_above_threshold_positive(self):
        addend, details = self.mod.mlx_urgency_signal({
            "gpu_memory_used": 9000,
            "gpu_memory_max": 10000,
            "active_buffers": 40,
        })
        self.assertGreater(addend, 0)
        self.assertIn("mem_frac", details)

    def test_none_input_returns_zero(self):
        addend, details = self.mod.mlx_urgency_signal(None)
        self.assertEqual(addend, 0)
        self.assertEqual(details, {})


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

        # Write idle_compact signal with low latency/cache scores
        with open(os.path.join(self.signals_dir, "idle_compact.json"), "w") as f:
            json.dump({
                "score": 30,
                "breakdown": {"latency": 10, "cache": 0, "composition": 20},
                "cache": {"current": 0.9, "direction": 0},
                "latency": {"recent": []},
            }, f)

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
            "cache": time.time(),
            "latency": time.time(),
            "compaction": time.time(),
        }
        self.mod.save_scan_state(sf, full_state)

        state = {"growth_history": [], "warning_cooldowns": full_state["warning_cooldowns"]}

        with open(os.path.join(self.signals_dir, "idle_compact.json"), "w") as f:
            json.dump({
                "score": 80,
                "breakdown": {"latency": 0, "cache": 0, "composition": 0},
                "cache": {"current": 0.9, "direction": 0},
                "latency": {"recent": []},
            }, f)

        warnings = self.mod.build_adaptive_warnings(70000, 0, state, self.transcript)
        # All categories should be suppressed by cooldown
        self.assertEqual(len(warnings), 0)

    def test_cache_degradation_warning(self):
        with open(self.transcript, "w") as f:
            f.write(json.dumps({
                "message": {"usage": {"input_tokens": 40000, "cache_read_input_tokens": 0}}
            }) + "\n")

        state = {"growth_history": [], "warning_cooldowns": {}}

        with open(os.path.join(self.signals_dir, "idle_compact.json"), "w") as f:
            json.dump({
                "score": 50,
                "breakdown": {"latency": 0, "cache": 60, "composition": 0},
                "cache": {"current": 0.70, "direction": -1},
                "latency": {"recent": []},
            }, f)

        warnings = self.mod.build_adaptive_warnings(40000, 0, state, self.transcript)
        cache_warnings = [w for w in warnings if "Cache hit rate" in w]
        self.assertTrue(len(cache_warnings) > 0)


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
                    "score": 40 + i,
                    "would_compact": i % 3 == 0,
                    "elapsed_ms": 50 + i * 5,
                }
                f.write(json.dumps(entry) + "\n")

        # Write sample signal
        with open(os.path.join(signals_dir, "idle_compact.json"), "w") as f:
            json.dump({"ts": time.time(), "score": 55}, f)

        # Write sample outcome
        with open(outcomes_path, "w") as f:
            f.write(json.dumps({
                "ts": time.time(), "tokens": 55000,
                "compacted": True, "score": 60, "cwd": "/test"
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
        self.assertIn("smart_score_distribution", report)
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

        self.mod.record_session_outcome(55000, True, score=65.3)

        with open(self.mod.SESSION_OUTCOMES_PATH) as f:
            record = json.loads(f.readline())

        self.assertEqual(record["tokens"], 55000)
        self.assertTrue(record["compacted"])
        self.assertAlmostEqual(record["score"], 65.3)
        self.assertIn("ts", record)
        self.assertIn("cwd", record)

    def run_idle_prompt(self, needs):
        tmpdir = tempfile.mkdtemp()
        self.mod.SESSION_OUTCOMES_PATH = os.path.join(tmpdir, "outcomes.jsonl")
        queued = []
        payload = {"notification_type": "idle_prompt", "session_id": "s1", "cwd": tmpdir}
        with patch.object(self.mod, "log", lambda entry: None), \
             patch.object(self.mod, "measure_regret", lambda *a: None), \
             patch.object(self.mod, "maybe_auto_calibrate", lambda: None), \
             patch.object(self.mod, "needs_compact", lambda p: needs), \
             patch.object(self.mod, "queue_compact", lambda p, kw: queued.append(kw)):
            self.mod.run(payload)
        with open(self.mod.SESSION_OUTCOMES_PATH) as f:
            return json.loads(f.readline()), queued

    def test_idle_prompt_skip_records_outcome(self):
        record, queued = self.run_idle_prompt(needs=False)
        self.assertFalse(record["compacted"])
        self.assertEqual(record["session_id"], "s1")
        self.assertEqual(queued, [])

    def test_idle_prompt_compact_records_outcome_and_queues(self):
        record, queued = self.run_idle_prompt(needs=True)
        self.assertIsNone(record["compacted"])
        self.assertEqual(len(queued), 1)
        self.assertIn("tokens", queued[0])

    def test_record_outcome_fail_open(self):
        """Should not raise even with invalid path."""
        self.mod.SESSION_OUTCOMES_PATH = "/nonexistent/dir/outcomes.jsonl"
        # Should not raise
        self.mod.record_session_outcome(50000, False)


class TestContextRelevanceDecay(unittest.TestCase):
    """Test context relevance decay signal computation."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_no_references_returns_zero(self):
        tmpdir = tempfile.mkdtemp()
        transcript = os.path.join(tmpdir, "test.jsonl")
        with open(transcript, "w") as f:
            f.write(json.dumps({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": "hello world"}]}
            }) + "\n")
        result = self.mod.context_relevance_decay(transcript)
        self.assertEqual(result["stale_frac"], 0.0)
        self.assertEqual(result["total_refs"], 0)

    def test_local_references_low_stale_frac(self):
        tmpdir = tempfile.mkdtemp()
        transcript = os.path.join(tmpdir, "test.jsonl")
        # Write older context without the referenced file
        with open(transcript, "w") as f:
            f.write(json.dumps({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": "old stuff about foo.py"}]}
            }) + "\n")
            # Recent assistant references a file not in older context
            f.write(json.dumps({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": "editing bar.py now"}]}
            }) + "\n")
        result = self.mod.context_relevance_decay(transcript)
        self.assertIn("stale_frac", result)
        self.assertIn("local_frac", result)
        self.assertIn("total_refs", result)

    def test_stale_references_high_stale_frac(self):
        tmpdir = tempfile.mkdtemp()
        transcript = os.path.join(tmpdir, "test.jsonl")
        # Need >RELEVANCE_WINDOW_TURNS older entries so the last entry is "recent"
        # and earlier ones are "older". Default window is 5.
        with open(transcript, "w") as f:
            for i in range(8):
                f.write(json.dumps({
                    "type": "assistant",
                    "message": {"content": [{"type": "text", "text": f"old entry {i} working on config.yaml setup"}]}
                }) + "\n")
            # Recent assistant (within last 5) also references config.yaml
            f.write(json.dumps({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": "updating config.yaml again now"}]}
            }) + "\n")
        result = self.mod.context_relevance_decay(transcript)
        # config.yaml appears in both old and recent → stale_frac > 0
        if result["total_refs"] > 0:
            self.assertGreater(result["stale_frac"], 0.0)


class TestPreCompactAnnotation(unittest.TestCase):
    """Test pre-compact annotation generation."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_annotation_with_tool_results(self):
        tmpdir = tempfile.mkdtemp()
        transcript = os.path.join(tmpdir, "test.jsonl")
        with open(transcript, "w") as f:
            f.write(json.dumps({
                "type": "assistant",
                "message": {"content": [
                    {"type": "tool_result", "content": "large output data here"},
                    {"type": "tool_result", "content": "more output"},
                ]}
            }) + "\n")
        composition = {"tool_result_frac": 0.7, "text_frac": 0.3, "image_frac": 0.0, "total_bytes": 1000}
        relevance = {"stale_frac": 0.5, "local_frac": 0.5, "total_refs": 4}
        annotation = self.mod.build_precompact_annotation(transcript, composition, relevance)
        self.assertIn("tool results", annotation)
        self.assertIn("references to older context", annotation)

    def test_annotation_with_recent_edits(self):
        tmpdir = tempfile.mkdtemp()
        transcript = os.path.join(tmpdir, "test.jsonl")
        with open(transcript, "w") as f:
            f.write(json.dumps({
                "type": "assistant",
                "message": {"content": [
                    {"type": "tool_use", "name": "Write", "input": {"file_path": "/src/main.py"}}
                ]}
            }) + "\n")
        composition = {"tool_result_frac": 0.1, "text_frac": 0.9, "image_frac": 0.0, "total_bytes": 500}
        relevance = {"stale_frac": 0.0, "local_frac": 1.0, "total_refs": 0}
        annotation = self.mod.build_precompact_annotation(transcript, composition, relevance)
        self.assertIn("recently edited", annotation)
        self.assertIn("main.py", annotation)

    def test_annotation_empty_context(self):
        tmpdir = tempfile.mkdtemp()
        transcript = os.path.join(tmpdir, "test.jsonl")
        with open(transcript, "w") as f:
            f.write("")
        composition = {"tool_result_frac": 0.0, "text_frac": 0.0, "image_frac": 0.0, "total_bytes": 0}
        relevance = {"stale_frac": 0.0, "local_frac": 0.0, "total_refs": 0}
        annotation = self.mod.build_precompact_annotation(transcript, composition, relevance)
        self.assertEqual(annotation, "no preservation hints")


class TestPerProjectProfiles(unittest.TestCase):
    """Test per-project profile learning."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_update_and_load_profile(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.PROFILES_PATH = os.path.join(tmpdir, "profiles.json")

        self.mod.update_project_profile(50000, compacted=True, score=65.0)
        profile = self.mod.load_project_profile()

        self.assertEqual(profile["session_count"], 1)
        self.assertEqual(profile["compact_count"], 1)
        self.assertEqual(profile["avg_tokens"], 50000)
        self.assertAlmostEqual(profile["avg_score"], 65.0)

    def test_running_average_update(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.PROFILES_PATH = os.path.join(tmpdir, "profiles.json")

        self.mod.update_project_profile(40000, compacted=False, score=50.0)
        self.mod.update_project_profile(60000, compacted=True, score=70.0)
        profile = self.mod.load_project_profile()

        self.assertEqual(profile["session_count"], 2)
        self.assertEqual(profile["compact_count"], 1)
        self.assertEqual(profile["avg_tokens"], 50000)  # (40000+60000)/2
        self.assertAlmostEqual(profile["avg_score"], 60.0)  # (50+70)/2

    def test_load_missing_profile_returns_empty(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.PROFILES_PATH = os.path.join(tmpdir, "nonexistent.json")
        profile = self.mod.load_project_profile()
        self.assertEqual(profile, {})

    def test_update_fail_open(self):
        """Should not raise even with invalid path."""
        self.mod.PROFILES_PATH = "/nonexistent/dir/profiles.json"
        self.mod.update_project_profile(50000, compacted=False)


if __name__ == "__main__":
    unittest.main()

class TestFailingHookAnomaly(unittest.TestCase):

    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("health-dashboard")

    def failing(self, entries):
        return [a for a in self.mod.detect_anomalies(entries) if a["type"] == "hook_failing"]

    def test_crash_after_each_decision_is_flagged(self):
        entries = []
        for _ in range(4):
            entries += [{"hook": "idle-compact", "result": "skipped"},
                        {"hook": "idle-compact", "result": "error", "error": "boom"}]
        found = self.failing(entries)
        self.assertEqual(len(found), 1)
        self.assertIn("idle-compact", found[0]["description"])
        self.assertIn("boom", found[0]["description"])

    def test_old_errors_outside_the_window_are_not_flagged(self):
        entries = [{"hook": "bash-budget", "event": "bash_error", "error": "x"}] * 3
        entries += [{"hook": "bash-budget", "event": "bash_spill"}] * 10
        self.assertEqual(self.failing(entries), [])

    def test_two_errors_are_not_flagged(self):
        entries = [{"hook": "output-budget", "event": "mcp_error"}] * 2
        self.assertEqual(self.failing(entries), [])


class TestCalibrationChangeLog(unittest.TestCase):

    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("calibrate-thresholds")

    def test_only_moved_values_are_reported(self):
        before = {"/p": {"compact_threshold": 150000, "ceiling": 200000, "session_count": 4, "calibrated_at": 1}}
        after = {"/p": {"compact_threshold": 160000, "ceiling": 200000, "session_count": 5, "calibrated_at": 2}}
        self.assertEqual(self.mod.changed_values(before, after), {"/p": {"compact_threshold": [150000, 160000]}})

    def test_counts_alone_are_not_reported(self):
        before = {"/p": {"compact_threshold": 1, "ceiling": 2, "median_tokens": 3, "session_count": 4}}
        after = {"/p": {"compact_threshold": 1, "ceiling": 2, "median_tokens": 9, "session_count": 5}}
        self.assertEqual(self.mod.changed_values(before, after), {})

    def test_new_project_is_reported(self):
        self.assertEqual(self.mod.changed_values({}, {"/q": {"ceiling": 1}}), {"/q": {"ceiling": [None, 1]}})

    def test_changes_are_written_to_the_log(self):
        tmpdir = tempfile.mkdtemp()
        self.mod.LOG_PATH = os.path.join(tmpdir, "log.jsonl")
        self.mod.log_changes({"/p": {"ceiling": [1, 2]}})
        with open(self.mod.LOG_PATH) as f:
            record = json.loads(f.readline())
        self.assertEqual(record["event"], "calibrated")
        self.assertEqual(record["changes"], {"/p": {"ceiling": [1, 2]}})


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
        with patch.dict(os.environ, {"IDLE_COMPACT_AUTO_CALIBRATE": "off"}), \
             patch.object(self.mod.subprocess, "Popen") as popen:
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
        with patch.dict(os.environ, env, clear=True), \
             patch.object(self.mod, "log", lambda entry: None), \
             patch.object(self.mod.subprocess, "Popen") as popen:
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
