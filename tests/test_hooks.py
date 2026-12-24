#!/usr/bin/env python3
"""Test suite for claude-auto-compact hooks.

Tests cover:
- idle-compact: cache ratio, cooldown scaling
- ctxwarn: incremental scanning, growth rate tracking, signal writing
- context-guard: output budgeting, log format normalization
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
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parent))

from isolated_home import IsolatedHome

HOOKS_DIR = Path(__file__).parent.parent / "hooks"
ISOLATED_HOME = IsolatedHome()
SCREEN_SAMPLES = json.loads(
    (Path(__file__).parent / "fixtures" / "idle-compact-screens.json").read_text(encoding="utf-8")
)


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
    # Prevent main() from running on import
    with patch.object(sys, "argv", [name]):
        spec.loader.exec_module(mod)
    return mod


class TestGainIsTooSmallScaling(unittest.TestCase):
    """Unit tests for Fix #2: context-aware min_gain scaling."""

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.transcript = os.path.join(self.tmpdir, "transcript.jsonl")
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            self.mod = load_hook("idle-compact")

    def tearDown(self):
        import shutil as _shutil

        _shutil.rmtree(self.tmpdir, ignore_errors=True)

    def _write_usage_entries(self, token_values):
        lines = []
        for tokens in token_values:
            entry = {
                "type": "assistant",
                "message": {"usage": {"input_tokens": tokens}},
                "timestamp": "2025-01-01T00:00:00Z",
            }
            lines.append(json.dumps(entry))
        with open(self.transcript, "w") as f:
            f.write("\n".join(lines) + "\n")

    def test_large_baseline_scales_min_gain_up(self):
        """base=300k -> scaled min_gain = max(40k, 45k) = 45k."""
        self._write_usage_entries([300000, 340000])
        # gain=40k < scaled_min_gain=45k -> should skip
        result = self.mod.gain_is_too_small(self.transcript, 340000, ceiling=500000)
        assert result

    def test_large_baseline_gain_above_scaled_threshold(self):
        """base=300k, tokens=360k -> gain=60k >= scaled 45k -> proceed."""
        self._write_usage_entries([300000, 360000])
        result = self.mod.gain_is_too_small(self.transcript, 360000, ceiling=500000)
        assert not result

    def test_very_large_baseline_caps_at_2x_default(self):
        """base=500k -> scaled would be 75k but capped at 80k (2x 40k)."""
        self._write_usage_entries([500000, 570000])
        # gain=70k < capped_min_gain=80k -> should skip
        result = self.mod.gain_is_too_small(self.transcript, 570000, ceiling=800000)
        assert result

    def test_near_ceiling_bypass_overrides_low_gain(self):
        """tokens >= 90% of ceiling bypasses gain check entirely."""
        self._write_usage_entries([100000, 110000])
        # gain=10k < default min_gain=40k, but 110k >= 90% of 120k ceiling
        result = self.mod.gain_is_too_small(self.transcript, 110000, ceiling=120000)
        assert not result

    def test_no_ceiling_parameter_works(self):
        """ceiling=None disables near-ceiling bypass."""
        self._write_usage_entries([100000, 110000])
        # gain=10k < min_gain=40k, no ceiling bypass
        result = self.mod.gain_is_too_small(self.transcript, 110000, ceiling=None)
        assert result


class TestIdleCompactCacheRatio(unittest.TestCase):
    """Test cache hit ratio calculation and adaptive threshold logic."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_cache_hit_ratio_high(self):
        entry = {
            "message": {
                "usage": {
                    "input_tokens": 1000,
                    "cache_read_input_tokens": 9000,
                    "cache_creation_input_tokens": 0,
                }
            }
        }
        self.assertAlmostEqual(self.mod.cache_hit_ratio(entry), 0.9, places=2)

    def test_cache_hit_ratio_zero(self):
        entry = {
            "message": {
                "usage": {
                    "input_tokens": 10000,
                    "cache_read_input_tokens": 0,
                    "cache_creation_input_tokens": 0,
                }
            }
        }
        assert self.mod.cache_hit_ratio(entry) == 0.0

    def test_cache_hit_ratio_sidechain_ignored(self):
        entry = {
            "isSidechain": True,
            "message": {
                "usage": {
                    "input_tokens": 1000,
                    "cache_read_input_tokens": 9000,
                    "cache_creation_input_tokens": 0,
                }
            },
        }
        assert self.mod.cache_hit_ratio(entry) == 0.0

    def test_needs_compact_skips_high_cache(self):
        tmpdir = tempfile.mkdtemp()
        transcript = os.path.join(tmpdir, "transcript.jsonl")
        with open(transcript, "w") as f:
            f.write(
                json.dumps(
                    {
                        "message": {
                            "usage": {
                                "input_tokens": 10000,
                                "cache_read_input_tokens": 60000,
                                "cache_creation_input_tokens": 0,
                            }
                        }
                    }
                )
                + "\n"
            )
        # ~85.7% cache ratio > 85% threshold → skip
        assert not self.mod.needs_compact({"transcript_path": transcript})

    def test_needs_compact_triggers_above_ceiling(self):
        tmpdir = tempfile.mkdtemp()
        transcript = os.path.join(tmpdir, "transcript.jsonl")
        with open(transcript, "w") as f:
            f.write(json.dumps({"message": {"usage": {"input_tokens": 5000}}}) + "\n")
            f.write(
                json.dumps(
                    {
                        "message": {
                            "usage": {
                                "input_tokens": 10000,
                                "cache_read_input_tokens": 150000,
                                "cache_creation_input_tokens": 0,
                            }
                        }
                    }
                )
                + "\n"
            )
        # 160K total > default ceiling (120K) → trigger regardless of cache
        assert self.mod.needs_compact({"transcript_path": transcript})


class TestCtxwarnIncrementalScanning(unittest.TestCase):
    """Test incremental transcript scanning and growth tracking."""

    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("ctxwarn")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.transcript = os.path.join(self.tmpdir, "transcript.jsonl")
        self.state_dir = os.path.join(self.tmpdir, "state")
        os.makedirs(self.state_dir, exist_ok=True)
        self.mod.STATE_DIR = self.state_dir

    def test_incremental_scan_detects_growth(self):
        with open(self.transcript, "w") as f:
            f.write(
                json.dumps(
                    {"message": {"usage": {"input_tokens": 1000, "cache_read_input_tokens": 0}}}
                )
                + "\n"
            )
        size1, _ = self.mod.scan_transcript_incremental(self.transcript, 5000)
        assert size1 == 1000

        with open(self.transcript, "a") as f:
            f.write(
                json.dumps(
                    {"message": {"usage": {"input_tokens": 5000, "cache_read_input_tokens": 0}}}
                )
                + "\n"
            )
        size2, _ = self.mod.scan_transcript_incremental(self.transcript, 5000)
        assert size2 == 5000

    def test_incremental_scan_resets_on_truncation(self):
        with open(self.transcript, "w") as f:
            for _ in range(100):
                f.write(
                    json.dumps(
                        {
                            "message": {
                                "usage": {"input_tokens": 50000, "cache_read_input_tokens": 0}
                            }
                        }
                    )
                    + "\n"
                )
        self.mod.scan_transcript_incremental(self.transcript, 5000)

        # Truncate (simulate /clear)
        with open(self.transcript, "w") as f:
            f.write(
                json.dumps(
                    {"message": {"usage": {"input_tokens": 500, "cache_read_input_tokens": 0}}}
                )
                + "\n"
            )
        size, _ = self.mod.scan_transcript_incremental(self.transcript, 5000)
        assert size == 500

    def test_growth_rate_computation(self):
        state = {
            "growth_history": [
                {"ts": 1000, "tokens": 10000},
                {"ts": 1001, "tokens": 15000},
                {"ts": 1002, "tokens": 20000},
            ]
        }
        rate, samples = self.mod.compute_growth_rate(state)
        self.assertAlmostEqual(rate, 5000.0, places=0)
        assert samples == 3


class TestCtxwarnCompactionCounting(unittest.TestCase):
    """One compaction is one boundary line plus one summary line, and counts once."""

    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("ctxwarn")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.transcript = os.path.join(self.tmpdir, "transcript.jsonl")
        self.mod.STATE_DIR = os.path.join(self.tmpdir, "state")
        self.mod.SIGNALS_DIR = os.path.join(self.tmpdir, "signals")
        self.addCleanup(shutil.rmtree, self.tmpdir, True)

    def append(self, *entries):
        with open(self.transcript, "a") as f:
            for entry in entries:
                f.write(json.dumps(entry) + "\n")

    @staticmethod
    def boundary():
        return {"type": "system", "subtype": "compact_boundary"}

    @staticmethod
    def summary():
        return {"type": "user", "isCompactSummary": True, "message": {"content": "x"}}

    def compactions(self):
        return self.mod.scan_transcript_incremental(self.transcript, 5000)[1]

    def test_boundary_and_summary_count_once(self):
        self.append(self.boundary(), self.summary())
        assert self.compactions() == 1

    def test_attachments_between_boundary_and_summary_still_count_once(self):
        attachment = {"type": "attachment", "attachment": {"type": "file"}}
        self.append(self.boundary(), attachment, attachment, attachment, self.summary())
        assert self.compactions() == 1

    def test_two_pairs_count_twice(self):
        self.append(self.boundary(), self.summary(), self.boundary(), self.summary())
        assert self.compactions() == 2

    def test_summary_only_legacy_transcript_is_counted(self):
        self.append(self.summary())
        assert self.compactions() == 1

    def test_boundary_and_summary_split_across_scans_count_once(self):
        self.append(self.boundary())
        assert self.compactions() == 1
        self.append(self.summary())
        assert self.compactions() == 1

    def test_one_pair_does_not_trigger_the_compaction_warning(self):
        self.append(self.boundary(), self.summary())
        assert self.warnings_for_prompt() == []

    def test_compaction_warning_is_shown_once_across_cooldown(self):
        self.append(self.boundary(), self.summary(), self.boundary(), self.summary())
        first = self.warnings_for_prompt()
        self.expire_cooldowns()
        assert len(first) == 1
        assert self.warnings_for_prompt() == []

    def warnings_for_prompt(self):
        size, compactions = self.mod.scan_transcript_incremental(self.transcript, 5000)
        state = self.mod.load_scan_state(self.mod.state_file(self.transcript))
        return self.mod.build_adaptive_warnings(size, compactions, state, self.transcript)

    def expire_cooldowns(self):
        path = self.mod.state_file(self.transcript)
        state = self.mod.load_scan_state(path)
        state["warning_cooldowns"] = {}
        self.mod.save_scan_state(path, state)


class TestContextGuardLogFormat(unittest.TestCase):
    """Test that context-guard emits normalized log format."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"CONTEXT_GUARD": "off"}):
            cls.mod = load_hook("context-guard")

    def test_log_format_has_required_fields(self):
        tmpdir = tempfile.mkdtemp()
        log_path = os.path.join(tmpdir, "log.jsonl")
        self.mod.LOG_PATH = log_path
        self.mod.STATE_DIR = tmpdir

        self.mod.log_event("test_kind", {"detail": "value"})

        with open(log_path) as f:
            entry = json.loads(f.readline())

        assert "ts" in entry
        assert "hook" in entry
        assert "event" in entry
        assert entry["hook"] == "context-guard"
        assert entry["event"] == "test_kind"
        assert isinstance(entry["ts"], float)


class TestCooldownScaling(unittest.TestCase):
    """Test post-compact cooldown scaling logic."""

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_scaled_wait_increases_with_compacts(self):
        wait_base = self.mod.scaled_wait_seconds({})
        assert wait_base == self.mod.WAIT_SECONDS

        now = time.time()
        state_with_compacts = {
            "s1": {
                "status": "pending",
                "ts": now,
                "compacts": [{"ts": now - 200}, {"ts": now - 100}],
            },
        }
        wait_scaled = self.mod.scaled_wait_seconds(state_with_compacts, session_id="s1")
        # 1 + min(MAX_WAIT_MULTIPLIER, 2) = 3x
        assert wait_scaled == self.mod.WAIT_SECONDS * 3

    def test_recent_compact_count_expires(self):
        now = time.time()
        state = {"s1": {"status": "done", "ts": now, "compacts": [{"ts": now - 7200}]}}
        assert self.mod.recent_compact_count(state, "s1") == 0

    def test_compacts_of_another_session_do_not_lengthen_the_wait(self):
        now = time.time()
        state = {"other": {"status": "done", "ts": now, "compacts": [{"ts": now}]}}
        assert self.mod.scaled_wait_seconds(state, session_id="s1") == self.mod.WAIT_SECONDS

    def test_malformed_compacts_are_ignored(self):
        for compacts in ("x", None, [5, {"ts": "x"}, {}]):
            assert self.mod.recent_compact_count({"s1": {"compacts": compacts}}, "s1") == 0


if __name__ == "__main__":
    unittest.main()


class TestCalibratedThresholdTier(unittest.TestCase):
    """Calibrated thresholds act as a per-project tier between config.json and default."""

    def setUp(self):
        sys.path.insert(
            0, os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(__file__))), "hooks")
        )
        import ctx_guard_config as m

        self.mod = m
        fd, self.path = tempfile.mkstemp(suffix=".json")
        os.close(fd)
        self.mod.CALIBRATED_PATH = self.path
        self._cwd = os.getcwd()

    def tearDown(self):
        os.unlink(self.path)
        os.chdir(self._cwd)

    def write(self, data):
        with open(self.path, "w") as f:
            json.dump(data, f)

    def test_calibrated_wins_over_default(self):
        os.chdir(tempfile.mkdtemp())
        self.write(
            {
                os.getcwd(): {
                    "compact_threshold": 45000,
                    "ceiling": 90000,
                }
            }
        )
        value, source = self.mod.resolve("idle_compact_tokens")
        assert (value, source) == (45000, "calibrated")
        value, source = self.mod.resolve("idle_compact_ceiling")
        assert (value, source) == (90000, "calibrated")

    def test_calibrated_clamped_to_validation(self):
        os.chdir(tempfile.mkdtemp())
        self.write({os.getcwd(): {"compact_threshold": 999999}})
        value, source = self.mod.resolve("idle_compact_tokens")
        assert source == "calibrated"
        assert value == self.mod.VALIDATION["idle_compact_tokens"]["max"]

    def test_missing_or_corrupt_falls_through(self):
        os.chdir(tempfile.mkdtemp())
        with open(self.path, "w") as f:
            f.write("not json{")
        value, source = self.mod.resolve("idle_compact_tokens")
        assert source == "default"
        assert value == self.mod.DEFAULTS["idle_compact_tokens"]

    def test_other_project_ignored(self):
        os.chdir(tempfile.mkdtemp())
        self.write({"/some/other/project": {"compact_threshold": 45000}})
        value, source = self.mod.resolve("idle_compact_tokens")
        assert source == "default"

    def test_keys_without_calibration_go_to_default(self):
        os.chdir(tempfile.mkdtemp())
        self.write({os.getcwd(): {"compact_threshold": 45000}})
        value, source = self.mod.resolve("idle_compact_wait")
        assert source == "default"


if __name__ == "__main__":
    unittest.main()


class TestCalibrateLoopClosure(unittest.TestCase):
    """calibrate-thresholds: non-compacted pool, ceiling invariant, damping."""

    @classmethod
    def setUpClass(cls):
        sys.path.insert(
            0, os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(__file__))), "hooks")
        )
        import importlib.machinery
        import importlib.util

        name = "ccg_calibrate_test"
        spec = importlib.util.spec_from_loader(
            name,
            importlib.machinery.SourceFileLoader(
                name,
                os.path.join(
                    os.path.dirname(os.path.dirname(os.path.realpath(__file__))),
                    "hooks",
                    "calibrate-thresholds",
                ),
            ),
        )
        cls.mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.mod)

    def test_uses_noncompact_pool_and_envelope(self):
        now = time.time()
        recs = [
            {"ts": now, "cwd": "/p", "tokens": 50000, "compacted": False, "threshold": 40000},
            {"ts": now, "cwd": "/p", "tokens": 55000, "compacted": False, "threshold": 40000},
            {"ts": now, "cwd": "/p", "tokens": 60000, "compacted": False, "threshold": 40000},
            {"ts": now, "cwd": "/p", "tokens": 90000, "compacted": False, "threshold": 40000},
            {"ts": now, "cwd": "/p", "tokens": 100000, "compacted": False, "threshold": 40000},
        ]
        cal = self.mod.calibrate(recs, previous_calibrated={})
        proj = cal["/p"]
        # non-compacted at-threshold median is 60000 -> threshold 51000
        assert proj["compact_threshold"] == 51000
        # envelope: ceiling >= threshold * 2 and >= threshold * 1.25
        assert proj["ceiling"] >= proj["compact_threshold"] * 2

    def test_falls_back_to_all_sessions_without_threshold_field(self):
        now = time.time()
        recs = [
            {"ts": now, "cwd": "/q", "tokens": t, "compacted": False}
            for t in (20000, 25000, 30000, 35000, 40000)
        ]
        cal = self.mod.calibrate(recs, previous_calibrated={})
        assert "/q" in cal

    def test_damping_limits_big_jump(self):
        now = time.time()
        recs = [
            {"ts": now, "cwd": "/r", "tokens": t, "compacted": False, "threshold": 40000}
            for t in (50000, 55000, 60000, 90000, 100000)
        ]
        prev = {"/r": {"compact_threshold": 40000, "ceiling": 80000}}
        cal = self.mod.calibrate(recs, previous_calibrated=prev)
        thr = cal["/r"]["compact_threshold"]
        # raw 51000 is a >25% jump from 40000 -> damped to 40000 + 0.5*11000
        assert thr == 45500
        assert cal["/r"]["ceiling"] > thr


class TestRegretWeighting(unittest.TestCase):
    """Regretful compacts pull the calibrated threshold up."""

    @classmethod
    def setUpClass(cls):
        sys.path.insert(
            0, os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(__file__))), "hooks")
        )
        import importlib.machinery
        import importlib.util

        name = "ccg_calibrate_test3"
        spec = importlib.util.spec_from_loader(
            name,
            importlib.machinery.SourceFileLoader(
                name,
                os.path.join(
                    os.path.dirname(os.path.dirname(os.path.realpath(__file__))),
                    "hooks",
                    "calibrate-thresholds",
                ),
            ),
        )
        cls.mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.mod)

    def _base_recs(self, cwd):
        now = time.time()
        return [
            {"ts": now, "cwd": cwd, "tokens": t, "compacted": False, "threshold": 40000}
            for t in (45000, 50000, 55000, 60000, 65000)
        ]

    def test_high_regret_raises_threshold(self):
        recs = self._base_recs("/r1")
        ts = time.time() + 60
        recs += [
            {
                "ts": ts,
                "cwd": "/r1",
                "tokens": 20000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.9,
            },
            {
                "ts": ts,
                "cwd": "/r1",
                "tokens": 25000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.85,
            },
            {
                "ts": ts,
                "cwd": "/r1",
                "tokens": 30000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.8,
            },
        ]
        base = self.mod.calibrate(self._base_recs("/r1"), previous_calibrated={})
        with_regret = self.mod.calibrate(recs, previous_calibrated={})
        assert with_regret["/r1"]["compact_threshold"] > base["/r1"]["compact_threshold"]

    def test_low_regret_leaves_threshold_alone(self):
        recs = self._base_recs("/r2")
        # Future timestamps: decay_weight returns exactly 1.0 for every
        # record (age_days < 0 clamp), so the (weight, regret) tuples sort
        # purely by regret value and the weighted median deterministically
        # lands on the middle regret: 0.3. Near-equal real timestamps leave
        # 1e-15 float noise in the weights, which reorders the sort run to
        # run and makes the median flake.
        ts = time.time() + 60
        recs += [
            {
                "ts": ts,
                "cwd": "/r2",
                "tokens": 20000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.2,
            },
            {
                "ts": ts,
                "cwd": "/r2",
                "tokens": 25000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.3,
            },
            {
                "ts": ts,
                "cwd": "/r2",
                "tokens": 30000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.9,
            },
        ]
        base = self.mod.calibrate(self._base_recs("/r2"), previous_calibrated={})
        with_regret = self.mod.calibrate(recs, previous_calibrated={})
        assert with_regret["/r2"]["compact_threshold"] == base["/r2"]["compact_threshold"]
        # exact-equal decay weights make the weighted median the middle regret value
        assert with_regret["/r2"]["median_regret"] == 0.3


class TestCalibrateIgnoresPending(unittest.TestCase):
    """calibrate-thresholds: compacted=None records enter no pool."""

    @classmethod
    def setUpClass(cls):
        sys.path.insert(
            0, os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(__file__))), "hooks")
        )
        import importlib.machinery
        import importlib.util

        name = "ccg_calibrate_test2"
        spec = importlib.util.spec_from_loader(
            name,
            importlib.machinery.SourceFileLoader(
                name,
                os.path.join(
                    os.path.dirname(os.path.dirname(os.path.realpath(__file__))),
                    "hooks",
                    "calibrate-thresholds",
                ),
            ),
        )
        cls.mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.mod)

    def test_pending_records_excluded(self):
        now = time.time()
        recs = [
            {
                "ts": now,
                "cwd": "/z",
                "tokens": 99000,
                "compacted": None,
                "would_compact": True,
                "threshold": 40000,
            },
        ] + [
            {"ts": now, "cwd": "/z", "tokens": t, "compacted": False, "threshold": 40000}
            for t in (45000, 50000, 55000, 60000, 65000)
        ]
        cal = self.mod.calibrate(recs, previous_calibrated={})
        # median of at-threshold non-compacted pool (45000..65000) is 55000;
        # if the pending 99000 leaked in, the median would shift upward
        assert cal["/z"]["median_tokens"] == 55000

    def test_per_record_threshold_comparison(self):
        now = time.time()
        # session A ran with threshold 30000, session B with threshold 80000;
        # the old min() logic would admit B's 50000 tokens as at-threshold
        recs = [
            {"ts": now, "cwd": "/w", "tokens": 32000, "compacted": False, "threshold": 30000},
            {
                "ts": now,
                "cwd": "/w",
                "tokens": 50000,
                "compacted": False,
                "threshold": 80000,
            },  # never reached its own threshold
        ] + [
            {"ts": now, "cwd": "/w", "tokens": t, "compacted": False, "threshold": 40000}
            for t in (45000, 50000, 55000, 60000, 65000)
        ]
        cal = self.mod.calibrate(recs, previous_calibrated={})
        # 50000 (threshold 80000) must be excluded: pool is 32000..65000 (6
        # records), weighted median is 50000
        assert cal["/w"]["median_tokens"] == 50000


if __name__ == "__main__":
    unittest.main()


class TestRegretPoolExclusion(unittest.TestCase):
    """Regret records are quality labels, never token-pool samples."""

    @classmethod
    def setUpClass(cls):
        sys.path.insert(
            0, os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(__file__))), "hooks")
        )
        import importlib.machinery
        import importlib.util

        name = "ccg_calibrate_test4"
        spec = importlib.util.spec_from_loader(
            name,
            importlib.machinery.SourceFileLoader(
                name,
                os.path.join(
                    os.path.dirname(os.path.dirname(os.path.realpath(__file__))),
                    "hooks",
                    "calibrate-thresholds",
                ),
            ),
        )
        cls.mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.mod)

    def test_regret_records_excluded_from_ceiling_pool(self):
        now = time.time()
        recs = [
            {"ts": now, "cwd": "/c", "tokens": t, "compacted": False, "threshold": 40000}
            for t in (45000, 50000, 55000, 60000, 65000)
        ]
        # small post-compact regret records would drag the p90 ceiling down
        # if they leaked into the token pools
        recs += [
            {
                "ts": now,
                "cwd": "/c",
                "tokens": 8000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.4,
            },
            {
                "ts": now,
                "cwd": "/c",
                "tokens": 9000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.5,
            },
            {
                "ts": now,
                "cwd": "/c",
                "tokens": 7000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.4,
            },
        ]
        base = self.mod.calibrate(recs[:5], previous_calibrated={})
        with_regret = self.mod.calibrate(recs, previous_calibrated={})
        assert with_regret["/c"]["ceiling"] == base["/c"]["ceiling"]
        assert base["/c"]["median_regret"] is None
        assert with_regret["/c"]["median_regret"] is not None

    def test_single_regret_sample_does_not_bump(self):
        now = time.time()
        recs = [
            {"ts": now, "cwd": "/d", "tokens": t, "compacted": False, "threshold": 40000}
            for t in (45000, 50000, 55000, 60000, 65000)
        ]
        recs.append(
            {
                "ts": now,
                "cwd": "/d",
                "tokens": 20000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.95,
            }
        )
        base = self.mod.calibrate(recs[:5], previous_calibrated={})
        with_regret = self.mod.calibrate(recs, previous_calibrated={})
        assert with_regret["/d"]["compact_threshold"] == base["/d"]["compact_threshold"]
        assert with_regret["/d"]["median_regret"] is None


class TestIdleCompactWorkerArgs(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def run_main_with_command(self, command):
        with (
            patch.object(sys, "argv", command[1:]),
            patch.object(self.mod, "compact_when_idle") as compact,
        ):
            self.mod.main()
        return compact

    def test_spawn_command_round_trips_through_main(self):
        outcome = {"tokens": 90000, "cwd": "/a b/c", "session_id": "s1", "threshold": 60000}
        command = self.mod.worker_command("s1", "/t/x.jsonl", 123.5, "/dev/ttys001", outcome)
        with patch.dict(os.environ, {"IDLE_COMPACT": ""}):
            compact = self.run_main_with_command(command)
        compact.assert_called_once_with(
            "s1", "/t/x.jsonl", 123.5, "/dev/ttys001", outcome, None, None
        )

    def test_owner_pid_round_trips_through_main(self):
        command = self.mod.worker_command("s1", "/t/x.jsonl", 1.0, "/dev/ttys001", {}, 4096, 4242)
        with patch.dict(os.environ, {"IDLE_COMPACT": ""}):
            compact = self.run_main_with_command(command)
        assert compact.call_args[0][5:] == (4096, 4242)

    def test_offset_round_trips_through_main(self):
        command = self.mod.worker_command("s1", "/t/x.jsonl", 1.0, "/dev/ttys001", {}, 4096)
        with patch.dict(os.environ, {"IDLE_COMPACT": ""}):
            compact = self.run_main_with_command(command)
        assert compact.call_args[0][5] == 4096

    def test_empty_outcome_round_trips_as_empty_dict(self):
        command = self.mod.worker_command("s1", "/t/x.jsonl", 1.0, "/dev/ttys001")
        with patch.dict(os.environ, {"IDLE_COMPACT": ""}):
            compact = self.run_main_with_command(command)
        assert compact.call_args[0][4] == {}

    def test_bad_outcome_json_becomes_none(self):
        assert self.mod.parse_outcome_kwargs("{not json") is None
        assert self.mod.parse_outcome_kwargs("[1]") is None


class TestIdleCompactEffectiveCeiling(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def write_transcript(self, input_tokens, cache_read):
        path = os.path.join(tempfile.mkdtemp(), "t.jsonl")
        usage = {
            "input_tokens": input_tokens,
            "cache_read_input_tokens": cache_read,
            "cache_creation_input_tokens": 0,
        }
        with open(path, "w") as handle:
            handle.write(json.dumps({"message": {"usage": {"input_tokens": 5000}}}) + "\n")
            handle.write(json.dumps({"message": {"usage": usage}}) + "\n")
        return path

    def test_ceiling_is_lifted_above_threshold(self):
        assert self.mod.effective_ceiling(170000, 120000) == 190000

    def test_ceiling_unchanged_when_already_above(self):
        assert self.mod.effective_ceiling(60000, 120000) == 120000

    def test_cache_rule_applies_when_threshold_is_above_default_ceiling(self):
        path = self.write_transcript(10000, 175000)
        env = {"IDLE_COMPACT_TOKENS": "170000"}
        with patch.dict(os.environ, env), patch.object(self.mod, "log"):
            assert not self.mod.needs_compact({"transcript_path": path})

    def test_low_cache_between_threshold_and_lifted_ceiling_compacts(self):
        path = self.write_transcript(180000, 5000)
        with (
            patch.dict(os.environ, {"IDLE_COMPACT_TOKENS": "170000"}),
            patch.object(self.mod, "log"),
        ):
            assert self.mod.needs_compact({"transcript_path": path})


class TestIdleCompactBaseGuard(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def write_lines(self, entries):
        path = os.path.join(tempfile.mkdtemp(), "t.jsonl")
        with open(path, "w") as handle:
            for entry in entries:
                handle.write(json.dumps(entry) + "\n")
        return path

    def usage(self, tokens):
        return {"type": "assistant", "message": {"usage": {"input_tokens": tokens}}}

    def boundary(self):
        return {"type": "system", "subtype": "compact_boundary"}

    def test_base_is_first_usage_when_no_compact(self):
        path = self.write_lines([self.usage(100000), self.usage(120000)])
        assert self.mod.session_base_tokens(path) == 100000

    def test_base_is_first_usage_after_last_boundary(self):
        entries = [
            self.usage(50000),
            self.boundary(),
            self.usage(100000),
            self.boundary(),
            self.usage(110000),
            self.usage(150000),
        ]
        assert self.mod.session_base_tokens(self.write_lines(entries)) == 110000

    def test_high_base_session_is_skipped_with_reason(self):
        path = self.write_lines([self.boundary(), self.usage(100000), self.usage(125000)])
        logged = []
        # Ceiling must be above current tokens (125k) so the ceiling bypass does not
        # fire first — we want to test that the gain check blocks compaction when
        # growth is below min_gain despite being above threshold.
        with (
            patch.dict(
                os.environ, {"IDLE_COMPACT_TOKENS": "60000", "IDLE_COMPACT_CEILING": "200000"}
            ),
            patch.object(self.mod, "log", logged.append),
        ):
            assert not self.mod.needs_compact({"transcript_path": path})
        assert logged[0]["result"] == "skipped-low-gain"
        assert logged[0]["base"] == 100000
        assert logged[0]["gain"] == 25000

    def test_enough_gain_compacts(self):
        path = self.write_lines([self.boundary(), self.usage(100000), self.usage(150000)])
        with (
            patch.dict(
                os.environ, {"IDLE_COMPACT_TOKENS": "60000", "IDLE_COMPACT_CACHE_RATIO": "1.1"}
            ),
            patch.object(self.mod, "log"),
        ):
            assert self.mod.needs_compact({"transcript_path": path})

    def test_min_gain_env_overrides_default(self):
        path = self.write_lines([self.boundary(), self.usage(100000), self.usage(125000)])
        env = {
            "IDLE_COMPACT_TOKENS": "60000",
            "IDLE_COMPACT_MIN_GAIN": "20000",
            "IDLE_COMPACT_CACHE_RATIO": "1.1",
        }
        with patch.dict(os.environ, env), patch.object(self.mod, "log"):
            assert self.mod.needs_compact({"transcript_path": path})

    def test_bad_min_gain_env_falls_back_to_default(self):
        with patch.dict(os.environ, {"IDLE_COMPACT_MIN_GAIN": "lots"}):
            assert self.mod.get_min_gain() == 40000


class TestIdleCompactScreenReasons(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_every_shared_screen_sample_gets_its_verdict(self):
        for sample in SCREEN_SAMPLES:
            with self.subTest(sample["name"]):
                reason = self.mod.screen_check("\n".join(sample["screen"]))[0]
                assert (reason or "safe") == sample["expected"]

    def test_last_prompt_line_is_cut_to_80_chars(self):
        line = "❯ " + "x" * 200
        assert len(self.mod.last_prompt_line([line])) == 80

    def test_last_prompt_line_empty_without_prompt(self):
        assert self.mod.last_prompt_line(["nothing"]) == ""

    def test_unsafe_screen_logs_reason_without_extra_text(self):
        with patch.object(self.mod, "run_iterm", return_value="Do you want to go\n❯\n"):
            result, details = self.mod.attempt_compact("/dev/ttys001")
        assert result == "screen-not-safe"
        assert details["failed_check"] == "dialog"
        assert set(details) == {"failed_check", "last_prompt_line"}

    def test_send_passes_the_screen_that_was_judged_safe(self):
        calls = []

        def fake_iterm(tty, action, expected=""):
            calls.append((action, expected))
            return "❯\n" if action == "read" else "sent"

        with patch.object(self.mod, "run_iterm", side_effect=fake_iterm):
            result, details = self.mod.attempt_compact("/dev/ttys001")
        assert result == "sent"
        assert calls == [("read", ""), ("send", "❯\n")]

    def test_screen_changed_before_send_is_reported_not_sent(self):
        def fake_iterm(tty, action, expected=""):
            return "❯\n" if action == "read" else "screen-changed"

        with patch.object(self.mod, "run_iterm", side_effect=fake_iterm):
            result, _ = self.mod.attempt_compact("/dev/ttys001")
        assert result == "screen-changed"


class IdleCompactWorkerCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def setUp(self):
        self.dir = tempfile.mkdtemp()
        for name, leaf in (
            ("STATE_DIR", ""),
            ("STATE_PATH", "idle-compact.json"),
            ("LOG_PATH", "log.jsonl"),
            ("LOCK_PATH", "idle-compact.lock"),
            ("SESSION_OUTCOMES_PATH", "session-outcomes.jsonl"),
        ):
            patcher = patch.object(
                self.mod, name, os.path.join(self.dir, leaf) if leaf else self.dir
            )
            patcher.start()
            self.addCleanup(patcher.stop)
        self.path = os.path.join(self.dir, "t.jsonl")
        self.write_lines([{"type": "ai-title"}])
        self.kwargs = {
            "tokens": 90000,
            "session_id": "s1",
            "threshold": 60000,
            "ceiling": 120000,
            "threshold_source": "default",
            "cwd": "/w",
        }

    def write_lines(self, entries):
        with open(self.path, "w") as handle:
            handle.writelines(json.dumps(entry) + "\n" for entry in entries)

    def append_line(self, entry):
        with open(self.path, "a") as handle:
            handle.write(json.dumps(entry) + "\n")

    def read_jsonl(self, name):
        path = os.path.join(self.dir, name)
        if not os.path.exists(path):
            return []
        with open(path) as handle:
            return [json.loads(line) for line in handle if line.strip()]

    def results(self):
        return [row.get("result") for row in self.read_jsonl("log.jsonl")]

    def last_outcome(self):
        return self.read_jsonl("session-outcomes.jsonl")[-1]

    def state(self):
        with open(self.mod.STATE_PATH) as handle:
            return json.load(handle)

    def run_worker(self, iterm_answer="sent", append_on_send=None, mtime=1.0):
        def fake_iterm(tty, action, expected=""):
            if action == "read":
                return "❯\n"
            if append_on_send:
                self.append_line(append_on_send)
            return iterm_answer

        with patch.object(self.mod, "run_iterm", side_effect=fake_iterm):
            self.mod.compact_when_idle("s1", self.path, mtime, "/dev/ttys9", self.kwargs, 0, None)


class TestIdleCompactShadow(IdleCompactWorkerCase):
    def test_shadow_does_not_send_and_logs_would_send(self):
        calls = []

        def fake_iterm(tty, action, expected=""):
            calls.append(action)
            return "❯\n"

        with (
            patch.dict(os.environ, {"IDLE_COMPACT": "shadow"}),
            patch.object(self.mod, "run_iterm", side_effect=fake_iterm),
        ):
            self.mod.compact_when_idle("s1", self.path, 1.0, "/dev/ttys9", self.kwargs, 0, None)
        assert calls == ["read"]
        assert self.results() == ["would-send"]
        assert (self.last_outcome()["compacted"], self.last_outcome()["decision"]) == (
            False,
            "would-send",
        )

    def test_shadow_does_not_count_as_a_recent_compact(self):
        with (
            patch.dict(os.environ, {"IDLE_COMPACT": "shadow"}),
            patch.object(self.mod, "run_iterm", return_value="❯\n"),
        ):
            self.mod.compact_when_idle("s1", self.path, 1.0, "/dev/ttys9", self.kwargs, 0, None)
        entry = self.state()["s1"]
        assert entry["status"] == "shadow"
        assert self.mod.recent_compact_count(self.state(), "s1") == 0
        assert self.mod.already_handled(entry, 1.0)

    def finish_with(self, result):
        with patch.object(self.mod, "attempt_if_still_there", return_value=(result, {})):
            self.mod.compact_when_idle("s1", self.path, 1.0, "/dev/ttys9", self.kwargs, 0, None)

    def test_a_skipped_attempt_does_not_count_as_a_recent_compact(self):
        self.finish_with("screen-not-safe")
        assert self.state()["s1"]["status"] == "done"
        assert self.mod.recent_compact_count(self.state(), "s1") == 0

    def test_a_sent_compact_still_counts_after_the_next_idle_claim(self):
        with patch.object(self.mod, "confirm_sent"):
            self.finish_with("sent")
        assert self.mod.claim_idle("s1", 2.0, self.path)
        assert self.state()["s1"]["status"] == "pending"
        assert self.mod.recent_compact_count(self.state(), "s1") == 1

    def test_shadow_log_line_has_the_fields_of_a_sent_line(self):
        with (
            patch.dict(os.environ, {"IDLE_COMPACT": "shadow"}),
            patch.object(self.mod, "run_iterm", return_value="❯\n"),
        ):
            self.mod.compact_when_idle("s1", self.path, 1.0, "/dev/ttys9", self.kwargs, 0, None)
        row = self.read_jsonl("log.jsonl")[-1]
        assert (row["tty"], row["session_id"]) == ("/dev/ttys9", "s1")

    def test_shadow_still_refuses_an_unsafe_screen(self):
        with (
            patch.dict(os.environ, {"IDLE_COMPACT": "shadow"}),
            patch.object(self.mod, "run_iterm", return_value="Do you want to go\n❯\n"),
        ):
            self.mod.compact_when_idle("s1", self.path, 1.0, "/dev/ttys9", self.kwargs, 0, None)
        assert self.results() == ["screen-not-safe"]


class TestIdleCompactWorkerError(IdleCompactWorkerCase):
    def worker_args(self, extra=()):
        return ["s1", self.path, "1.0", "/dev/ttys9", json.dumps(self.kwargs), "0", *extra]

    def run_failing(self, args, target="run_iterm", error=OSError("boom")):
        with patch.object(self.mod, target, side_effect=error):
            with self.assertRaises(type(error)):
                self.mod.run_worker(args)

    def test_osascript_failure_closes_the_pending_outcome(self):
        self.run_failing(self.worker_args())
        assert (self.last_outcome()["compacted"], self.last_outcome()["decision"]) == (
            False,
            "worker-error",
        )
        assert len(self.read_jsonl("session-outcomes.jsonl")) == 1

    def test_error_outcome_keeps_the_decision_context(self):
        self.run_failing(self.worker_args())
        row = self.last_outcome()
        assert (row["tokens"], row["threshold"], row["session_id"], row["would_compact"]) == (
            90000,
            60000,
            "s1",
            True,
        )

    def test_transcript_read_failure_closes_the_outcome(self):
        self.run_failing(self.worker_args(), target="IdleWatch", error=OSError("cannot read"))
        assert self.last_outcome()["decision"] == "worker-error"

    def test_state_lock_failure_closes_the_outcome(self):
        self.run_failing(self.worker_args(), target="scaled_wait_seconds", error=OSError("lock"))
        assert self.last_outcome()["decision"] == "worker-error"

    def fail_in_confirm_phase(self, target):
        def fake_iterm(tty, action, expected=""):
            return "❯\n" if action == "read" else "sent"

        with (
            patch.object(self.mod, "run_iterm", side_effect=fake_iterm),
            patch.object(self.mod, target, side_effect=OSError("gone")),
        ):
            with self.assertRaises(OSError):
                self.mod.run_worker(self.worker_args())

    def assert_sent_but_unconfirmed(self):
        row = self.last_outcome()
        assert (row["compacted"], row["decision"]) == (True, "worker-error-after-send")
        assert len(self.read_jsonl("session-outcomes.jsonl")) == 1
        assert "_confirm" not in self.state()

    def test_failure_while_waiting_for_the_boundary_is_sent_but_unconfirmed(self):
        self.fail_in_confirm_phase("wait_for_compact_marker")
        self.assert_sent_but_unconfirmed()

    def test_failure_resetting_misses_is_sent_but_unconfirmed(self):
        with patch.object(self.mod, "wait_for_compact_marker", return_value=True):
            self.fail_in_confirm_phase("reset_misses")
        self.assert_sent_but_unconfirmed()

    def test_failure_registering_a_miss_is_sent_but_unconfirmed(self):
        with patch.object(self.mod, "wait_for_compact_marker", return_value=False):
            self.fail_in_confirm_phase("register_miss")
        self.assert_sent_but_unconfirmed()

    def test_a_failure_before_the_send_stays_a_plain_worker_error(self):
        self.run_failing(self.worker_args())
        self.run_failing(self.worker_args(), target="IdleWatch")
        assert [r["decision"] for r in self.read_jsonl("session-outcomes.jsonl")] == [
            "worker-error",
            "worker-error",
        ]

    def test_the_sent_flag_does_not_leak_into_the_next_run(self):
        self.fail_in_confirm_phase("wait_for_compact_marker")
        self.run_failing(self.worker_args())
        assert self.last_outcome()["decision"] == "worker-error"

    def test_bad_argument_closes_the_outcome(self):
        with self.assertRaises(ValueError):
            self.mod.run_worker(self.worker_args()[:5] + ["x"])
        assert self.last_outcome()["decision"] == "worker-error"

    def test_an_outcome_already_written_is_not_doubled(self):
        def fail_after_recording(*args, **kwargs):
            self.mod._record_worker_outcome(
                self.path, self.kwargs, compacted=False, decision="compact-missed"
            )
            raise OSError("late")

        with patch.object(self.mod, "compact_when_idle", side_effect=fail_after_recording):
            with self.assertRaises(OSError):
                self.mod.run_worker(self.worker_args())
        assert [r["decision"] for r in self.read_jsonl("session-outcomes.jsonl")] == [
            "compact-missed"
        ]

    def test_no_outcome_kwargs_means_no_outcome_on_error(self):
        args = self.worker_args()[:4]
        self.run_failing(args)
        assert self.read_jsonl("session-outcomes.jsonl") == []

    def test_main_still_logs_the_error_line(self):
        with (
            patch.object(self.mod, "run_iterm", side_effect=OSError("boom")),
            patch.object(sys, "argv", ["idle-compact", "--worker", *self.worker_args()]),
            patch.dict(os.environ, {"IDLE_COMPACT": "on"}),
        ):
            self.mod.main()
        assert self.results() == ["error"]
        assert self.read_jsonl("log.jsonl")[-1]["error"] == "boom"
        assert self.last_outcome()["decision"] == "worker-error"


class TestIdleCompactLostOutcomes(IdleCompactWorkerCase):
    ENV = {
        "IDLE_COMPACT_WAIT": "300",
        "IDLE_COMPACT_CONFIRM_SECONDS": "300",
        "IDLE_COMPACT_CACHE_WAIT": "off",
    }

    def write_outcomes(self, rows):
        with open(self.mod.SESSION_OUTCOMES_PATH, "w") as handle:
            handle.writelines(json.dumps(row) + "\n" for row in rows)

    def pending(self, age, session="s1"):
        return {
            "ts": time.time() - age,
            "tokens": 90000,
            "compacted": None,
            "cwd": "/w",
            "threshold": 60000,
            "ceiling": 120000,
            "threshold_source": "default",
            "would_compact": True,
            "session_id": session,
        }

    def answer(self, age, session="s1", compacted=False):
        return {**self.pending(age, session), "compacted": compacted, "decision": "compact-missed"}

    def close(self):
        with patch.dict(os.environ, self.ENV):
            self.mod.close_lost_outcomes()
        return self.read_jsonl("session-outcomes.jsonl")

    def test_a_pending_record_past_every_wait_is_closed_as_worker_lost(self):
        self.write_outcomes([self.pending(7200)])
        rows = self.close()
        assert len(rows) == 2
        assert (rows[1]["compacted"], rows[1]["decision"]) == (False, "worker-lost")

    def test_the_closing_record_keeps_the_decision_context(self):
        self.write_outcomes([self.pending(7200)])
        row = self.close()[1]
        assert (row["tokens"], row["threshold"], row["ceiling"], row["cwd"], row["session_id"]) == (
            90000,
            60000,
            120000,
            "/w",
            "s1",
        )
        assert row["would_compact"] is True

    def test_a_pending_record_inside_the_longest_wait_is_left_alone(self):
        self.write_outcomes([self.pending(600)])
        assert len(self.close()) == 1

    def test_a_pending_record_answered_by_its_worker_is_left_alone(self):
        self.write_outcomes([self.pending(7200), self.answer(7100)])
        assert len(self.close()) == 2

    def test_an_answer_for_another_session_does_not_close_it(self):
        self.write_outcomes([self.pending(7200), self.answer(7100, session="s2")])
        assert len(self.close()) == 3

    def test_a_skipped_record_does_not_answer_a_pending_one(self):
        skipped = {**self.answer(7100), "would_compact": False}
        self.write_outcomes([self.pending(7200), skipped])
        assert len(self.close()) == 3

    def test_closing_twice_adds_one_record(self):
        self.write_outcomes([self.pending(7200)])
        self.close()
        assert len(self.close()) == 2

    def test_each_worker_outcome_answers_one_pending_record(self):
        self.write_outcomes([self.pending(9000), self.pending(8000), self.answer(7900)])
        rows = self.close()
        assert [r.get("decision") for r in rows[3:]] == ["worker-lost"]

    def test_a_pending_record_without_a_session_is_left_alone(self):
        self.write_outcomes([{**self.pending(7200), "session_id": None}])
        assert len(self.close()) == 1

    def test_a_week_old_pending_record_is_left_alone(self):
        self.write_outcomes([self.pending(8 * 24 * 3600)])
        assert len(self.close()) == 1

    def test_a_missing_outcomes_file_is_not_created(self):
        self.close()
        assert not os.path.exists(self.mod.SESSION_OUTCOMES_PATH)

    def test_a_longer_wait_setting_keeps_the_record_open_longer(self):
        self.write_outcomes([self.pending(7200)])
        with patch.dict(os.environ, {**self.ENV, "IDLE_COMPACT_WAIT": "3000"}):
            self.mod.close_lost_outcomes()
        assert len(self.read_jsonl("session-outcomes.jsonl")) == 1

    def test_the_cache_wait_counts_toward_the_longest_wait(self):
        self.write_outcomes([self.pending(7200)])
        with patch.dict(os.environ, {**self.ENV, "IDLE_COMPACT_CACHE_WAIT": "on"}):
            self.mod.close_lost_outcomes()
        assert len(self.read_jsonl("session-outcomes.jsonl")) == 1

    def test_a_regret_record_does_not_answer_a_pending_one(self):
        regret = {**self.answer(7100, compacted=True), "decision": "regret"}
        self.write_outcomes([self.pending(7200), regret])
        assert len(self.close()) == 3

    def test_already_handled_queue_writes_its_own_outcome(self):
        with (
            patch.object(self.mod, "find_terminal", return_value=("/dev/ttys9", None)),
            patch.object(self.mod, "claim_idle", return_value=False),
        ):
            self.mod.queue_compact({"session_id": "s1", "transcript_path": self.path}, self.kwargs)
        row = self.last_outcome()
        assert (row["compacted"], row["would_compact"], row["decision"]) == (
            False,
            True,
            "already-handled",
        )

    def test_an_already_handled_decision_leaves_nothing_to_close(self):
        handled = self.answer(7100)
        handled["decision"] = "already-handled"
        rows = [
            self.pending(9000),
            self.answer(8900),
            self.pending(8000),
            handled,
            self.pending(7000),
            self.answer(6900),
        ]
        self.write_outcomes(rows)
        assert len(self.close()) == len(rows)

    def test_run_closes_lost_outcomes_on_an_idle_prompt(self):
        self.write_outcomes([self.pending(7200)])
        self.write_lines([{"type": "ai-title"}])
        payload = {
            "notification_type": "idle_prompt",
            "session_id": "s9",
            "cwd": "/w",
            "transcript_path": self.path,
        }
        with patch.dict(os.environ, self.ENV):
            self.mod.run(payload)
        decisions = [r.get("decision") for r in self.read_jsonl("session-outcomes.jsonl")]
        assert "worker-lost" in decisions


@patch.dict(os.environ, {"IDLE_COMPACT_CONFIRM_SECONDS": "0"})
class TestIdleCompactConfirmation(IdleCompactWorkerCase):
    BOUNDARY = {"type": "system", "subtype": "compact_boundary"}

    def test_boundary_after_send_is_confirmed(self):
        self.run_worker(append_on_send=self.BOUNDARY)
        assert self.results() == ["sent", "compact-confirmed"]
        assert (self.last_outcome()["compacted"], self.last_outcome()["decision"]) == (True, "sent")

    def test_no_boundary_is_a_miss(self):
        self.run_worker()
        assert self.results() == ["sent", "compact-missed"]
        assert (self.last_outcome()["compacted"], self.last_outcome()["decision"]) == (
            False,
            "compact-missed",
        )
        assert self.state()["_confirm"]["misses"] == 1

    def test_only_one_outcome_is_recorded_per_send(self):
        self.run_worker(append_on_send=self.BOUNDARY)
        assert len(self.read_jsonl("session-outcomes.jsonl")) == 1

    def test_a_confirmed_compact_resets_the_count(self):
        self.mod.register_miss()
        self.mod.register_miss()
        self.run_worker(append_on_send=self.BOUNDARY)
        assert "_confirm" not in self.state()

    def test_no_boundary_and_a_gone_session_is_unconfirmed_not_a_miss(self):
        def fake_iterm(tty, action, expected=""):
            return "❯\n" if action == "read" else "sent"

        with (
            patch.object(self.mod, "run_iterm", side_effect=fake_iterm),
            patch.object(self.mod, "session_left_terminal", side_effect=[False, True]),
        ):
            self.mod.compact_when_idle("s1", self.path, 1.0, "/dev/ttys9", self.kwargs, 0, 4242)
        assert self.results() == ["sent", "compact-unconfirmed"]
        assert self.read_jsonl("log.jsonl")[-1]["reason"] == "session-gone"
        assert (self.last_outcome()["compacted"], self.last_outcome()["decision"]) == (
            False,
            "compact-unconfirmed",
        )
        assert "_confirm" not in self.state()

    def test_screen_changed_is_not_confirmed_or_missed(self):
        self.run_worker(iterm_answer="screen-changed")
        assert self.results() == ["screen-changed"]
        assert "_confirm" not in self.state()

    def test_confirm_seconds_defaults_and_rejects_bad_values(self):
        for raw in ("", "x", "-1", "nan", "inf"):
            with patch.dict(os.environ, {"IDLE_COMPACT_CONFIRM_SECONDS": raw}):
                assert self.mod.confirm_seconds() == 300
        with patch.dict(os.environ, {"IDLE_COMPACT_CONFIRM_SECONDS": "2.5"}):
            assert self.mod.confirm_seconds() == 2.5

    def test_waits_and_polls_until_the_boundary_shows_up(self):
        watch = self.mod.IdleWatch(self.path, os.path.getsize(self.path), time.time())
        sleeps = []

        def fake_sleep(seconds):
            sleeps.append(seconds)
            self.append_line(self.BOUNDARY)

        with patch.object(self.mod.time, "sleep", side_effect=fake_sleep):
            assert self.mod.wait_for_compact_marker(watch, 30)
        assert len(sleeps) == 1
        assert sleeps[0] <= self.mod.POLL_SECONDS


@patch.dict(os.environ, {"IDLE_COMPACT_CONFIRM_SECONDS": "0"})
class TestIdleCompactPause(IdleCompactWorkerCase):
    def test_three_misses_in_a_row_pause_for_a_day(self):
        for _ in range(3):
            self.run_worker()
        entry = self.state()["_confirm"]
        assert entry["misses"] == 3
        self.assertAlmostEqual(entry["paused_until"] - time.time(), 24 * 3600, delta=60)
        assert self.results().count("paused") == 1

    def test_two_misses_do_not_pause(self):
        for _ in range(2):
            self.run_worker()
        assert "paused_until" not in self.state()["_confirm"]
        assert "paused" not in self.results()

    def test_a_run_during_the_pause_logs_and_does_not_queue(self):
        for _ in range(3):
            self.run_worker()
        outcome_kwargs = dict(self.kwargs)
        with (
            patch.object(self.mod, "needs_compact", return_value=True),
            patch.object(self.mod, "queue_compact") as queue,
            patch.object(self.mod, "measure_regret"),
            patch.object(self.mod, "context_tokens", return_value=90000),
        ):
            self.mod.run(
                {
                    "notification_type": "idle_prompt",
                    "session_id": "s1",
                    "cwd": "/w",
                    "transcript_path": self.path,
                }
            )
        queue.assert_not_called()
        assert self.results()[-2:] == ["needs-compact", "paused-after-misses"]
        assert (self.last_outcome()["compacted"], self.last_outcome()["would_compact"]) == (
            False,
            False,
        )
        assert outcome_kwargs == self.kwargs

    def test_after_the_pause_the_count_resets_and_queueing_resumes(self):
        for _ in range(3):
            self.run_worker()
        state = self.state()
        state["_confirm"]["paused_until"] = time.time() - 1
        self.mod.save_state(state)
        with (
            patch.object(self.mod, "needs_compact", return_value=True),
            patch.object(self.mod, "queue_compact") as queue,
            patch.object(self.mod, "measure_regret"),
            patch.object(self.mod, "context_tokens", return_value=90000),
        ):
            self.mod.run(
                {
                    "notification_type": "idle_prompt",
                    "session_id": "s1",
                    "cwd": "/w",
                    "transcript_path": self.path,
                }
            )
        queue.assert_called_once()
        assert "_confirm" not in self.state()

    def test_a_miss_more_than_a_day_after_the_last_one_starts_the_count_again(self):
        self.mod.save_state({"_confirm": {"misses": 2, "ts": time.time() - 24 * 3600 - 60}})
        assert self.mod.register_miss()[0] == 1

    def test_a_miss_within_a_day_adds_to_the_count(self):
        self.mod.save_state({"_confirm": {"misses": 2, "ts": time.time() - 3600}})
        assert self.mod.register_miss()[0] == 3

    def test_a_worker_that_waited_through_a_pause_does_not_type(self):
        for _ in range(3):
            self.run_worker()
        calls = []

        def fake_iterm(tty, action, expected=""):
            calls.append(action)
            return "❯\n"

        with patch.object(self.mod, "run_iterm", side_effect=fake_iterm):
            self.mod.compact_when_idle("s1", self.path, 1.0, "/dev/ttys9", self.kwargs, 0, None)
        assert calls == []
        assert self.results()[-1] == "paused-after-misses"
        assert self.last_outcome()["decision"] == "paused-after-misses"
        assert self.state()["_confirm"]["misses"] == 3

    def test_the_pause_outcome_from_run_carries_its_decision(self):
        for _ in range(3):
            self.run_worker()
        with (
            patch.object(self.mod, "needs_compact", return_value=True),
            patch.object(self.mod, "queue_compact"),
            patch.object(self.mod, "measure_regret"),
            patch.object(self.mod, "context_tokens", return_value=90000),
        ):
            self.mod.run(
                {
                    "notification_type": "idle_prompt",
                    "session_id": "s1",
                    "cwd": "/w",
                    "transcript_path": self.path,
                }
            )
        assert self.last_outcome()["decision"] == "paused-after-misses"

    def test_a_late_miss_during_a_pause_keeps_the_pause_and_logs_nothing_new(self):
        for _ in range(3):
            self.run_worker()
        until = self.state()["_confirm"]["paused_until"]
        self.run_worker()
        assert self.state()["_confirm"]["paused_until"] == until
        assert self.results().count("paused") == 1


class TestIdleCompactIdleWatch(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def make_watch(self, start_lines=({"type": "user"}, {"type": "assistant"})):
        path = os.path.join(tempfile.mkdtemp(), "t.jsonl")
        with open(path, "w") as handle:
            handle.writelines(json.dumps(entry) + "\n" for entry in start_lines)
        return path, self.mod.IdleWatch(path, os.path.getsize(path), time.time())

    def append(self, path, text):
        with open(path, "a") as handle:
            handle.write(text)

    def test_bookkeeping_lines_written_while_away_do_not_end_the_idle(self):
        path, watch = self.make_watch()
        for entry in (
            {"type": "system", "subtype": "away_summary"},
            {"type": "cost-state"},
            {"type": "system", "subtype": "turn_duration"},
            {"type": "ai-title"},
        ):
            self.append(path, json.dumps(entry) + "\n")
        assert watch.check()
        assert watch.settled()
        assert watch.details()["ignored"] == {
            "away_summary": 1,
            "cost-state": 1,
            "turn_duration": 1,
            "ai-title": 1,
        }

    def test_real_activity_ends_the_idle_with_its_type(self):
        for entry in (
            {"type": "user", "message": {"content": "secret text"}},
            {"type": "assistant"},
            {"type": "api-request"},
            {"type": "queue-operation", "operation": "enqueue"},
            {"type": "system", "subtype": "local_command"},
        ):
            path, watch = self.make_watch()
            self.append(path, json.dumps(entry) + "\n")
            assert not watch.check(), entry
            assert watch.details()["last_type"] == entry["type"]
            assert "secret text" not in json.dumps(watch.details())

    def test_unparsed_line_counts_as_activity(self):
        path, watch = self.make_watch()
        self.append(path, "not json\n")
        assert not watch.check()
        assert watch.details()["last_type"] == "unparsed"

    def test_partial_line_is_judged_once_complete(self):
        path, watch = self.make_watch()
        self.append(path, '{"type": "us')
        assert watch.check()
        self.append(path, 'er"}\n')
        assert not watch.check()
        assert watch.details()["last_type"] == "user"

    def test_partial_line_at_deadline_is_not_settled(self):
        path, watch = self.make_watch()
        self.append(path, '{"type": "system"')
        assert watch.check()
        assert not watch.settled()
        assert watch.details()["last_type"] == "partial-line"

    def test_truncated_transcript_ends_the_idle(self):
        path, watch = self.make_watch()
        open(path, "w").close()
        assert not watch.check()
        assert watch.details()["last_type"] == "truncated"

    def test_unicode_line_separator_inside_a_line_does_not_split_it(self):
        path, watch = self.make_watch()
        self.append(
            path,
            json.dumps({"type": "ai-title", "title": "a\u2028b\u0085c"}, ensure_ascii=False) + "\n",
        )
        assert watch.check()
        assert watch.details()["ignored"] == {"ai-title": 1}

    def test_offset_in_the_middle_of_a_line_skips_the_fragment(self):
        path, _ = self.make_watch()
        self.append(path, json.dumps({"type": "system", "subtype": "turn_duration"}) + "\n")
        watch = self.mod.IdleWatch(path, os.path.getsize(path) - 10, time.time())
        assert watch.check()
        self.append(path, json.dumps({"type": "user"}) + "\n")
        assert not watch.check()

    def test_worker_without_offset_starts_at_current_size(self):
        path, _ = self.make_watch()
        assert self.mod.start_offset(path, None) == os.path.getsize(path)
        assert self.mod.start_offset(path, 7) == 7


class TestContextGuardExecWord(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"CONTEXT_GUARD": "off"}):
            cls.mod = load_hook("context-guard")

    def test_command_position_matches(self):
        for command in (
            "exec foo",
            "a; exec b",
            "a && exec b",
            "(exec z)",
            "then exec y",
            "a\nexec b",
            "if x; then exec y",
            "a | exec b",
            "FOO=1 exec cmd",
            'A=1 B="x" exec cmd',
        ):
            with self.subTest(command=command):
                assert self.mod.EXEC_WORD.search(command)

    def test_argument_position_does_not_match(self):
        for command in (
            "docker exec x",
            'echo "run exec now"',
            "kubectl exec -it pod -- sh",
            "git exec-path",
            "ls execs",
            "FOO=1 docker exec x",
        ):
            with self.subTest(command=command):
                assert not self.mod.EXEC_WORD.search(command)

    def test_docker_exec_gets_wrapped(self):
        assert not self.mod.bash_should_skip({"command": "docker exec x ls"})

    def test_bare_exec_is_skipped(self):
        assert self.mod.bash_should_skip({"command": "exec foo"})


class TestFilterPartialLineScan(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("context-guard-filter")

    def run_filter(self, payload):
        out = io.BytesIO()
        capped = self.mod.Capped(out)
        capped.feed(payload)
        capped.finish("spill.txt")
        return out.getvalue().decode()

    def payload_with_error_in_cut_line(self):
        return b"h" * self.mod.HEAD + b"ok\n" * 2000 + b"fatal boom " + b"z" * self.mod.TAIL

    def test_leftover_partial_line_is_scanned_at_finish(self):
        shown = self.run_filter(self.payload_with_error_in_cut_line())
        assert "error-looking lines" in shown
        assert "fatal boom" in shown

    def test_clean_partial_line_adds_no_hit(self):
        payload = b"h" * self.mod.HEAD + b"ok\n" * 2000 + b"all fine " + b"z" * self.mod.TAIL
        assert "error-looking lines" not in self.run_filter(payload)


class TestFilterHitLineCrossingChunks(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("context-guard-filter")

    def hits_after(self, *dropped_chunks):
        capped = self.mod.Capped(io.BytesIO())
        for chunk in dropped_chunks:
            capped.scan_middle(chunk)
        capped.scan_partial()
        return capped.hits

    def test_a_long_error_line_keeps_its_start_when_it_crosses_a_chunk(self):
        hits = self.hits_after(b"fatal: disk gone " + b"a" * 400, b"b" * 100 + b"\nrest\n")
        assert hits == [(b"fatal: disk gone " + b"a" * 400)[: self.mod.HIT_LINE_BYTES]]

    def test_an_error_line_split_over_three_chunks_is_still_reported_once(self):
        hits = self.hits_after(b"error: bad " + b"a" * 400, b"c" * 400, b"d\n")
        assert len(hits) == 1
        assert hits[0].startswith(b"error: bad ")

    def test_an_error_line_ending_at_the_stream_end_keeps_its_start(self):
        hits = self.hits_after(b"error: bad " + b"a" * 400)
        assert hits[0].startswith(b"error: bad ")
        assert len(hits[0]) == self.mod.HIT_LINE_BYTES

    def test_a_keyword_right_after_a_non_ascii_letter_is_found(self):
        line = "caf\u00e9error here".encode()
        assert self.hits_after(line + b"\n") == [line]

    def test_a_keyword_past_the_first_300_bytes_of_a_line_is_not_a_hit(self):
        assert self.hits_after(b"b" * 400 + b" fatal late\n") == []

    def test_a_cut_line_is_not_glued_to_a_later_piece_of_itself(self):
        first = b"a" * (self.mod.HIT_LINE_BYTES - 1) + b" zzzzz"
        assert self.hits_after(first, b"error\n") == []


class TestFilterOutputDoesNotDependOnReadSizes(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("context-guard-filter")

    def shown_for(self, chunks):
        out = io.BytesIO()
        capped = self.mod.Capped(out)
        for chunk in chunks:
            capped.feed(chunk)
        capped.finish("spill.txt")
        return out.getvalue()

    def mixed_payload(self):
        lines = (
            b"plain line\n"
            + b"a" * (self.mod.HIT_LINE_BYTES - 1)
            + b" zzzzzerror\n"
            + b"b" * 400
            + b" fatal late\n"
            + "caf\u00e9error here\n".encode()
            + b"Error: early\n"
            + "\u4e2d".encode() * 150
            + b" panic\n"
        )
        return b"h" * self.mod.HEAD + lines * 30 + b"\nend\n" + b"t" * 2500

    def test_the_output_is_the_same_however_the_input_is_split(self):
        payload = self.mixed_payload()
        whole = self.shown_for([payload])
        for size in (7, 299, 300, 301, 4096, self.mod.CHUNK):
            chunks = [payload[i : i + size] for i in range(0, len(payload), size)]
            with self.subTest(size=size):
                assert self.shown_for(chunks) == whole
        assert "caf\u00e9error here".encode() in whole
        assert b"zzzzzerror" not in whole
        assert b"fatal late" not in whole


class TestFilterCutsOnCharacterBoundaries(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("context-guard-filter")

    def shown_for(self, chunks):
        out = io.BytesIO()
        capped = self.mod.Capped(out)
        for chunk in chunks:
            capped.feed(chunk)
        capped.finish("spill.txt")
        return out.getvalue()

    def test_a_character_straddling_the_head_limit_is_not_split(self):
        text = "a" * (self.mod.HEAD - 1) + "\u00e9" * 5000
        shown = self.shown_for([text.encode()])
        shown.decode("utf-8")
        assert shown.startswith(b"a" * (self.mod.HEAD - 1) + b"\n")

    def test_a_character_split_between_two_chunks_at_the_head_limit_is_not_split(self):
        head = ("a" * (self.mod.HEAD - 2) + "\u20ac").encode()
        chunks = [head[:-1], head[-1:] + ("\u20ac" * 5000).encode()]
        self.shown_for(chunks).decode("utf-8")

    def test_a_character_straddling_the_tail_start_is_not_split(self):
        text = "a" * self.mod.HEAD + "b" * 6000 + "\U0001f600" * 1000 + "x"
        self.shown_for([text.encode()]).decode("utf-8")

    def test_short_multibyte_output_comes_back_whole(self):
        text = ("\u00e9" * 100).encode()
        assert self.shown_for([text[:101], text[101:]]) == text

    def test_a_character_split_across_chunks_inside_the_head_is_rejoined(self):
        text = ("\u20ac" * 100).encode()
        assert self.shown_for([text[:1], text[1:2], text[2:]]) == text


class TestContextGuardFilterSelection(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"CONTEXT_GUARD": "off"}):
            cls.mod = load_hook("context-guard")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmpdir, ignore_errors=True)
        self.filter_bin = Path(self.tmpdir) / "context-guard-filter-bin"
        self.filter_bin.write_text("#!/bin/sh\ncat\n")

    def run_wrapped(self, command, python=None):
        spill = Path(self.tmpdir) / "spill.txt"
        with (
            patch.object(self.mod, "FILTER_BIN", str(self.filter_bin)),
            patch.object(self.mod, "FILTER", str(HOOKS_DIR / "context-guard-filter")),
            patch.object(sys, "executable", python or sys.executable),
        ):
            wrapped = self.mod.bash_wrapper(command, str(spill))
        started = time.time()
        result = subprocess.run(
            ["bash", "-c", wrapped], capture_output=True, text=True, timeout=30, cwd=self.tmpdir
        )
        return result, time.time() - started

    def test_a_file_without_the_exec_bit_is_not_used_as_the_filter(self):
        self.filter_bin.chmod(0o644)
        result, _ = self.run_wrapped("echo hello")
        assert result.stdout == "hello\n"

    def launch(self):
        with patch.object(self.mod, "FILTER_BIN", str(self.filter_bin)):
            return self.mod.filter_launch("S", "M")

    def test_the_python_filter_runs_when_the_binary_is_not_executable(self):
        self.filter_bin.chmod(0o644)
        assert f"{sys.executable} -I" in self.launch()

    def test_an_executable_binary_is_used_as_the_filter(self):
        self.filter_bin.chmod(0o755)
        assert self.launch().startswith(str(self.filter_bin))

    def test_a_working_filter_does_not_wait_for_the_marker_timeout(self):
        self.filter_bin.chmod(0o644)
        result, seconds = self.run_wrapped("echo hello")
        assert result.stdout == "hello\n"
        assert seconds < 3

    def test_output_and_timing_survive_a_filter_that_cannot_start(self):
        self.filter_bin.chmod(0o644)
        result, seconds = self.run_wrapped("echo hello", python="/nonexistent/python")
        assert result.stdout == "hello\n"
        assert seconds < 3


class TestContextGuardTailLines(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"CONTEXT_GUARD": "off"}):
            cls.mod = load_hook("context-guard")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmpdir, ignore_errors=True)
        self.path = os.path.join(self.tmpdir, "transcript.jsonl")

    def write_lines(self, count, trailing_newline=True):
        lines = [f"line {index} \u00e9\u20ac".encode() for index in range(count)]
        body = b"\n".join(lines) + (b"\n" if trailing_newline else b"")
        with open(self.path, "wb") as handle:
            handle.write(body)
        return [line.decode() for line in lines]

    def stripped_tail(self, count):
        return [line.rstrip("\n") for line in self.mod.tail_lines(self.path, count)]

    def test_returns_the_last_lines_in_order(self):
        lines = self.write_lines(3000)
        assert self.stripped_tail(400) == lines[-400:]

    def test_a_file_shorter_than_the_count_returns_every_line(self):
        lines = self.write_lines(5)
        assert self.stripped_tail(400) == lines

    def test_a_last_line_without_a_newline_is_kept(self):
        lines = self.write_lines(1000, trailing_newline=False)
        assert self.stripped_tail(400) == lines[-400:]

    def test_invalid_bytes_are_dropped_like_errors_ignore(self):
        with open(self.path, "wb") as handle:
            handle.write(b"ok\xffgood\nnext\n")
        assert self.stripped_tail(5) == ["okgood", "next"]

    def test_only_the_end_of_a_big_file_is_read(self):
        self.write_lines(200000)
        counted = []

        class Counting:
            def __init__(self, handle):
                self.handle = handle

            def __enter__(self):
                return self

            def __exit__(self, *exc):
                self.handle.close()

            def __getattr__(self, name):
                return getattr(self.handle, name)

            def read(self, *args):
                data = self.handle.read(*args)
                counted.append(len(data))
                return data

            def readlines(self, *args):
                data = self.handle.readlines(*args)
                counted.append(sum(len(line) for line in data))
                return data

        with patch.object(
            self.mod, "open", lambda p, *a, **k: Counting(open(p, *a, **k)), create=True
        ):
            self.mod.tail_lines(self.path, 400)
        assert sum(counted) < 1000000


class TestContextGuardTailLinesOfHugeLines(unittest.TestCase):
    LINE_COUNT = 400
    LINE_BYTES = 100_000
    TIME_LIMIT_SECONDS = 2

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"CONTEXT_GUARD": "off"}):
            cls.mod = load_hook("context-guard")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmpdir, ignore_errors=True)
        self.path = os.path.join(self.tmpdir, "transcript.jsonl")
        with open(self.path, "wb") as handle:
            for index in range(self.LINE_COUNT):
                handle.write(f"{index:05d}".encode() + b"x" * self.LINE_BYTES + b"\n")

    def test_few_very_long_lines_are_read_in_linear_time(self):
        started = time.monotonic()
        lines = self.mod.tail_lines(self.path, self.LINE_COUNT)
        assert time.monotonic() - started < self.TIME_LIMIT_SECONDS
        assert len(lines) == self.LINE_COUNT
        assert lines[0].startswith("00000")
        assert lines[-1].startswith(f"{self.LINE_COUNT - 1:05d}")


class TestContextGuardPruneSpill(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"CONTEXT_GUARD": "off"}):
            cls.mod = load_hook("context-guard")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmpdir, ignore_errors=True)

    def old_file(self, name):
        path = os.path.join(self.tmpdir, name)
        Path(path).write_text("x")
        os.utime(path, (1, 1))
        return path

    def test_a_file_deleted_by_another_session_does_not_stop_the_prune(self):
        gone, kept = self.old_file("a"), self.old_file("b")
        real_remove = os.remove

        def racing_remove(path):
            if path == gone:
                real_remove(path)
            real_remove(path)

        with patch.object(self.mod.ctx_guard_hook.os, "remove", racing_remove):
            self.mod.ctx_guard_hook.prune_spill(self.tmpdir)
        assert not os.path.exists(kept)

    def test_a_missing_spill_folder_is_not_an_error(self):
        self.mod.ctx_guard_hook.prune_spill(os.path.join(self.tmpdir, "nope"))

    def test_fresh_spill_files_are_kept(self):
        fresh = os.path.join(self.tmpdir, "fresh")
        Path(fresh).write_text("x")
        old = self.old_file("old")
        self.mod.ctx_guard_hook.prune_spill(self.tmpdir)
        assert os.path.exists(fresh) and not os.path.exists(old)

    def test_every_budget_hook_uses_the_shared_prune(self):
        for name in ("context-guard", "bash-budget", "output-budget"):
            text = (HOOKS_DIR / name).read_text()
            assert "ctx_guard_hook.prune_spill(" in text, name
            assert "def prune_spill" not in text, name


class TestContextGuardPdfCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"CONTEXT_GUARD": "off"}):
            cls.mod = load_hook("context-guard")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmpdir, ignore_errors=True)

    def read_payload(self, name):
        path = os.path.join(self.tmpdir, name)
        Path(path).write_text("x" * (self.mod.READ_BUDGET + 10))
        return {"tool_name": "Read", "tool_input": {"file_path": path}}

    def test_upper_case_pdf_and_ipynb_are_left_alone(self):
        for name in ("A.PDF", "b.Ipynb", "c.pdf"):
            assert self.mod.guard_read(self.read_payload(name)) is None, name

    def test_a_big_text_file_is_still_capped(self):
        assert self.mod.guard_read(self.read_payload("big.txt")) is not None


class TestContextGuardTranscriptSizes(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"CONTEXT_GUARD": "off"}):
            cls.mod = load_hook("context-guard")

    def test_text_is_counted_in_characters(self):
        assert self.mod.content_size("\u00e9" * 10) == 10

    def test_blocks_are_counted_as_python_json_text(self):
        block = {"type": "text", "text": "\u00e9"}
        assert self.mod.content_size([block]) == len('{"type": "text", "text": "\u00e9"}')


SAMPLE_RECORDER = """
import sys, time
sys.path.insert(0, sys.argv[1])
import ctx_guard_compact_points as points
original = points.load_points
def slow_load():
    loaded = original()
    time.sleep(0.05)
    return loaded
points.load_points = slow_load
for index in range(8):
    transcript = sys.argv[2] + "/t-" + sys.argv[3] + "-" + str(index)
    open(transcript, "w").write(
        '{"compact_boundary": 1, "uuid": "' + sys.argv[3] + str(index) + '", '
        '"compactMetadata": {"trigger": "auto", "preTokens": 150000}}\\n'
    )
    points.record(transcript)
"""

TRIM_RECORDER = """
import sys, time
sys.path.insert(0, sys.argv[1])
import ctx_guard_trim_check as check
original = check.load_state
def slow_load():
    loaded = original()
    time.sleep(0.05)
    return loaded
check.load_state = slow_load
transcript = sys.argv[2] + "/transcript.jsonl"
for index in range(3):
    name = sys.argv[3] + str(index)
    check.record_trim(transcript, "toolu-" + name, "spill-" + name, "", "")
"""


class TestSharedStateIsLockedAcrossSessions(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.home, ignore_errors=True)
        self.state = Path(self.home) / ".claude" / "context-guard"
        self.state.mkdir(parents=True)
        (Path(self.home) / "transcript.jsonl").write_text(
            '{"type": "user", "version": "2.1.340"}\n'
        )

    def run_two(self, script):
        workers = [
            subprocess.Popen(
                [sys.executable, "-c", script, str(HOOKS_DIR), self.home, name],
                env={**os.environ, "HOME": self.home},
            )
            for name in ("a", "b")
        ]
        assert [worker.wait(60) for worker in workers] == [0, 0]

    def test_compact_points_from_two_sessions_are_all_kept(self):
        self.run_two(SAMPLE_RECORDER)
        samples = json.loads((self.state / "compact-points.json").read_text())["default"]
        assert len(samples) == 16

    def test_pending_trims_from_two_sessions_are_all_kept(self):
        self.run_two(TRIM_RECORDER)
        pending = json.loads((self.state / "trim-check.json").read_text())["pending"]
        assert len(pending) == 5


class TestPresets(unittest.TestCase):
    def setUp(self):
        sys.path.insert(
            0, os.path.join(os.path.dirname(os.path.dirname(os.path.realpath(__file__))), "hooks")
        )
        import ctx_guard_config as m

        self.mod = m

    def test_every_preset_sets_every_field(self):
        for name, preset in self.mod.PRESETS.items():
            assert set(preset) == set(self.mod.TUNING_KEYS), name

    def test_no_two_presets_share_the_same_values(self):
        values = [tuple(sorted(p.items())) for p in self.mod.PRESETS.values()]
        assert len(set(values)) == len(values)

    def test_every_preset_value_is_inside_its_validation_range(self):
        for name, preset in self.mod.PRESETS.items():
            for key, value in preset.items():
                bounds = self.mod.VALIDATION[key]
                assert bounds["min"] <= value <= bounds["max"], (name, key)
