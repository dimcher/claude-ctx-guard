"""Tests for the ctx-guard dashboard server and API endpoints."""
import json
import os
import sys
import tempfile
import threading
import time
import unittest
from http.client import HTTPConnection
from pathlib import Path
from unittest.mock import patch

# Add dashboard directory to path so we can import server module
DASHBOARD_DIR = Path(__file__).resolve().parent.parent / "dashboard"
sys.path.insert(0, str(DASHBOARD_DIR))

import server


class TestReadJsonl(unittest.TestCase):
    """Test JSONL file reading with various edge cases."""

    def test_reads_valid_jsonl(self):
        with tempfile.NamedTemporaryFile(mode="w", suffix=".jsonl", delete=False) as f:
            f.write('{"a": 1}\n{"b": 2}\n')
            f.flush()
            result = server.read_jsonl(Path(f.name))
        os.unlink(f.name)
        self.assertEqual(len(result), 2)
        self.assertEqual(result[0], {"a": 1})
        self.assertEqual(result[1], {"b": 2})

    def test_skips_malformed_lines(self):
        with tempfile.NamedTemporaryFile(mode="w", suffix=".jsonl", delete=False) as f:
            f.write('{"valid": true}\n{bad json\n{"also_valid": 42}\n')
            f.flush()
            result = server.read_jsonl(Path(f.name))
        os.unlink(f.name)
        self.assertEqual(len(result), 2)
        self.assertEqual(result[0]["valid"], True)
        self.assertEqual(result[1]["also_valid"], 42)

    def test_skips_empty_lines(self):
        with tempfile.NamedTemporaryFile(mode="w", suffix=".jsonl", delete=False) as f:
            f.write('\n{"x": 1}\n\n{"y": 2}\n\n')
            f.flush()
            result = server.read_jsonl(Path(f.name))
        os.unlink(f.name)
        self.assertEqual(len(result), 2)

    def test_returns_empty_for_missing_file(self):
        result = server.read_jsonl(Path("/nonexistent/path/file.jsonl"))
        self.assertEqual(result, [])

    def test_returns_empty_for_empty_file(self):
        with tempfile.NamedTemporaryFile(mode="w", suffix=".jsonl", delete=False) as f:
            f.write("")
            f.flush()
            result = server.read_jsonl(Path(f.name))
        os.unlink(f.name)
        self.assertEqual(result, [])


class TestComputeStats(unittest.TestCase):
    """Test aggregate statistics computation."""

    def test_empty_inputs(self):
        stats = server.compute_stats([], [])
        self.assertEqual(stats["log_entries"], 0)
        self.assertEqual(stats["session_outcomes"], 0)
        self.assertEqual(stats["tokens"]["avg"], 0)
        self.assertEqual(stats["compaction"]["total_compacted"], 0)
        self.assertEqual(stats["idle_compact"]["total_invocations"], 0)
        self.assertIn("generated_at", stats)

    def test_hook_stats_counting(self):
        log_entries = [
            {"hook": "idle-compact", "result": "sent"},
            {"hook": "idle-compact", "result": "skipped"},
            {"hook": "idle-compact", "result": "error"},
            {"hook": "bash-budget", "result": "ok"},
            {"hook": "bash-budget", "result": "ok"},
        ]
        stats = server.compute_stats(log_entries, [])
        self.assertEqual(stats["hooks"]["idle-compact"]["total"], 3)
        self.assertEqual(stats["hooks"]["idle-compact"]["errors"], 1)
        self.assertEqual(stats["hooks"]["bash-budget"]["total"], 2)
        self.assertEqual(stats["hooks"]["bash-budget"]["errors"], 0)

    def test_token_statistics(self):
        outcomes = [
            {"tokens": 50000},
            {"tokens": 80000},
            {"tokens": 100000},
            {"tokens": 0},  # should be excluded from avg/max
        ]
        stats = server.compute_stats([], outcomes)
        self.assertEqual(stats["tokens"]["avg"], 76667)  # (50k+80k+100k)/3 rounded
        self.assertEqual(stats["tokens"]["max"], 100000)
        self.assertEqual(stats["tokens"]["data_points"], 3)

    def test_compaction_savings(self):
        outcomes = [
            {"tokens": 100000, "post_tokens": 40000, "compacted": True},
            {"tokens": 80000, "post_tokens": 30000, "compacted": True},
            {"tokens": 50000, "compacted": False},  # no post_tokens
        ]
        stats = server.compute_stats([], outcomes)
        self.assertEqual(stats["compaction"]["total_compacted"], 2)
        self.assertEqual(stats["compaction"]["total_savings"], 110000)  # 60k + 50k
        self.assertEqual(stats["compaction"]["avg_savings"], 55000)
        self.assertEqual(stats["compaction"]["max_savings"], 60000)
        self.assertEqual(stats["compaction"]["savings_data_points"], 2)

    def test_idle_compact_stats(self):
        log_entries = [
            {"hook": "idle-compact", "result": "sent"},
            {"hook": "idle-compact", "result": "sent"},
            {"hook": "idle-compact", "result": "compact-confirmed"},
            {"hook": "idle-compact", "result": "skipped"},
            {"hook": "idle-compact", "result": "skipped-cache"},
            {"hook": "bash-budget", "result": "ok"},  # not idle-compact
        ]
        stats = server.compute_stats(log_entries, [])
        self.assertEqual(stats["idle_compact"]["total_invocations"], 5)
        self.assertEqual(stats["idle_compact"]["sent"], 2)
        self.assertEqual(stats["idle_compact"]["confirmed"], 1)
        self.assertEqual(stats["idle_compact"]["skipped"], 2)
        self.assertEqual(stats["idle_compact"]["confirmation_rate"], 50.0)

    def test_confirmation_rate_zero_when_no_sends(self):
        log_entries = [
            {"hook": "idle-compact", "result": "skipped"},
        ]
        stats = server.compute_stats(log_entries, [])
        self.assertEqual(stats["idle_compact"]["confirmation_rate"], 0)

    def test_error_types_counted(self):
        log_entries = [
            {"hook": "idle-compact", "result": "error"},
            {"hook": "idle-compact", "result": "worker-error"},
            {"hook": "idle-compact", "result": "worker-error-after-send"},
            {"hook": "idle-compact", "result": "sent"},
        ]
        stats = server.compute_stats(log_entries, [])
        self.assertEqual(stats["hooks"]["idle-compact"]["errors"], 3)


class TestComputeTimeline(unittest.TestCase):
    """Test time-series data computation for charts."""

    def test_empty_inputs(self):
        timeline = server.compute_timeline([], [])
        self.assertEqual(timeline["token_timeline"], [])
        self.assertEqual(timeline["compact_events"], [])
        self.assertEqual(timeline["hourly_activity"], {})

    def test_token_timeline_sorted_by_timestamp(self):
        outcomes = [
            {"ts": 1700000300, "tokens": 80000, "compacted": False},
            {"ts": 1700000100, "tokens": 50000, "compacted": False},
            {"ts": 1700000200, "tokens": 60000, "compacted": True, "post_tokens": 30000},
        ]
        timeline = server.compute_timeline([], outcomes)
        self.assertEqual(len(timeline["token_timeline"]), 3)
        self.assertEqual(timeline["token_timeline"][0]["ts"], 1700000100)
        self.assertEqual(timeline["token_timeline"][1]["ts"], 1700000200)
        self.assertEqual(timeline["token_timeline"][2]["ts"], 1700000300)

    def test_token_timeline_excludes_zero_tokens(self):
        outcomes = [
            {"ts": 1700000100, "tokens": 0},
            {"ts": 1700000200, "tokens": 50000},
        ]
        timeline = server.compute_timeline([], outcomes)
        self.assertEqual(len(timeline["token_timeline"]), 1)
        self.assertEqual(timeline["token_timeline"][0]["tokens"], 50000)

    def test_compact_events_only_for_confirmed(self):
        outcomes = [
            {"ts": 1700000100, "tokens": 100000, "post_tokens": 40000, "compacted": True},
            {"ts": 1700000200, "tokens": 80000, "compacted": False},
            {"ts": 1700000300, "tokens": 90000, "compacted": True},  # missing post_tokens
        ]
        timeline = server.compute_timeline([], outcomes)
        self.assertEqual(len(timeline["compact_events"]), 1)
        self.assertEqual(timeline["compact_events"][0]["pre"], 100000)
        self.assertEqual(timeline["compact_events"][0]["post"], 40000)
        self.assertEqual(timeline["compact_events"][0]["saved"], 60000)

    def test_hourly_activity_bucketing(self):
        log_entries = [
            {"ts": 1700000100, "hook": "idle-compact"},  # same hour
            {"ts": 1700000200, "hook": "idle-compact"},  # same hour
            {"ts": 1700003700, "hook": "bash-budget"},   # next hour
        ]
        timeline = server.compute_timeline(log_entries, [])
        hours = sorted(timeline["hourly_activity"].keys())
        self.assertEqual(len(hours), 2)
        first_hour = hours[0]
        self.assertEqual(timeline["hourly_activity"][first_hour]["idle-compact"], 2)

    def test_entries_without_timestamp_skipped(self):
        log_entries = [
            {"hook": "idle-compact"},  # no ts
            {"ts": 1700000100, "hook": "bash-budget"},
        ]
        timeline = server.compute_timeline(log_entries, [])
        total = sum(sum(v.values()) for v in timeline["hourly_activity"].values())
        self.assertEqual(total, 1)

    def test_session_trajectories_multi_session(self):
        """Per-session trajectories are separated by session_id."""
        import time
        now = time.time()
        outcomes = [
            {"ts": now - 200, "tokens": 50000, "session_id": "aaa111bbb222"},
            {"ts": now - 100, "tokens": 60000, "session_id": "aaa111bbb222"},
            {"ts": now - 150, "tokens": 80000, "session_id": "ccc333ddd444"},
            {"ts": now - 50, "tokens": 90000, "session_id": "ccc333ddd444"},
        ]
        timeline = server.compute_timeline([], outcomes)
        traj = timeline["session_trajectories"]
        self.assertEqual(len(traj), 2)
        # Keys are truncated to 8 chars
        self.assertIn("aaa111bb", traj)
        self.assertIn("ccc333dd", traj)
        # Each session's points are sorted by timestamp
        self.assertEqual(len(traj["aaa111bb"]), 2)
        self.assertEqual(traj["aaa111bb"][0]["tokens"], 50000)
        self.assertEqual(traj["aaa111bb"][1]["tokens"], 60000)
        self.assertEqual(len(traj["ccc333dd"]), 2)
        self.assertEqual(traj["ccc333dd"][0]["tokens"], 80000)
        self.assertEqual(traj["ccc333dd"][1]["tokens"], 90000)

    def test_session_trajectories_excludes_empty_session_id(self):
        """Outcomes without session_id appear in token_timeline but not trajectories."""
        import time
        now = time.time()
        outcomes = [
            {"ts": now - 200, "tokens": 50000},  # no session_id
            {"ts": now - 100, "tokens": 60000, "session_id": "abc123def456"},
        ]
        timeline = server.compute_timeline([], outcomes)
        # Both appear in aggregate timeline
        self.assertEqual(len(timeline["token_timeline"]), 2)
        # Only one session in trajectories
        self.assertEqual(len(timeline["session_trajectories"]), 1)
        self.assertIn("abc123de", timeline["session_trajectories"])

    def test_session_trajectories_short_id_truncation(self):
        """Session IDs longer than 8 chars are truncated; short IDs kept as-is."""
        import time
        now = time.time()
        outcomes = [
            {"ts": now - 200, "tokens": 50000, "session_id": "ab"},
            {"ts": now - 100, "tokens": 60000, "session_id": "abcdefghij"},
        ]
        timeline = server.compute_timeline([], outcomes)
        traj = timeline["session_trajectories"]
        self.assertIn("ab", traj)  # short ID kept as-is
        self.assertIn("abcdefgh", traj)  # long ID truncated to 8

    def test_cache_ratio_timeline(self):
        """Cache ratio timeline is populated from skipped-cache log entries."""
        log_entries = [
            {"ts": 1700000100, "result": "skipped-cache", "cache_ratio": 0.92},
            {"ts": 1700000200, "result": "sent"},  # no cache_ratio
            {"ts": 1700000300, "result": "skipped-cache", "cache_ratio": 0.88},
        ]
        timeline = server.compute_timeline(log_entries, [])
        crt = timeline["cache_ratio_timeline"]
        self.assertEqual(len(crt), 2)
        self.assertEqual(crt[0]["ratio"], 0.92)
        self.assertEqual(crt[1]["ratio"], 0.88)
        # Sorted by timestamp
        self.assertLessEqual(crt[0]["ts"], crt[1]["ts"])


class TestDashboardServer(unittest.TestCase):
    """Integration tests for the HTTP server endpoints."""

    @classmethod
    def setUpClass(cls):
        """Start a test server on a random port."""
        cls.port = 18765
        cls.server = server.HTTPServer(("127.0.0.1", cls.port), server.DashboardHandler)
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()
        time.sleep(0.3)  # Wait for server to start

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()

    def _get(self, path):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=5)
        conn.request("GET", path)
        resp = conn.getresponse()
        body = resp.read()
        conn.close()
        return resp.status, resp.getheader("Content-Type"), body

    def test_dashboard_html_served(self):
        status, content_type, body = self._get("/")
        self.assertEqual(status, 200)
        self.assertIn("text/html", content_type)
        self.assertIn(b"ctx-guard Dashboard", body)
        self.assertIn(b"chart.js", body.lower())

    def test_stats_api_returns_json(self):
        status, content_type, body = self._get("/api/stats")
        self.assertEqual(status, 200)
        self.assertIn("application/json", content_type)
        data = json.loads(body)
        self.assertIn("log_entries", data)
        self.assertIn("session_outcomes", data)
        self.assertIn("hooks", data)
        self.assertIn("tokens", data)
        self.assertIn("compaction", data)
        self.assertIn("idle_compact", data)
        self.assertIn("generated_at", data)

    def test_timeline_api_returns_json(self):
        status, content_type, body = self._get("/api/timeline")
        self.assertEqual(status, 200)
        self.assertIn("application/json", content_type)
        data = json.loads(body)
        self.assertIn("token_timeline", data)
        self.assertIn("compact_events", data)
        self.assertIn("hourly_activity", data)

    def test_stats_api_has_cors_header(self):
        """CORS header is set only for localhost origins (not wildcard *)."""
        conn = HTTPConnection("127.0.0.1", self.port, timeout=5)
        conn.request("GET", "/api/stats", headers={"Origin": "http://localhost:8765"})
        resp = conn.getresponse()
        cors = resp.getheader("Access-Control-Allow-Origin")
        resp.read()
        conn.close()
        self.assertEqual(cors, "http://localhost:8765")

    def test_unknown_path_returns_404_or_default(self):
        status, _, _ = self._get("/nonexistent/path")
        # SimpleHTTPRequestHandler returns 404 for unknown paths
        self.assertIn(status, [404, 200])  # 200 if directory listing enabled

    def test_index_html_alias(self):
        status_root, _, body_root = self._get("/")
        status_index, _, body_index = self._get("/index.html")
        self.assertEqual(status_root, status_index)
        self.assertEqual(body_root, body_index)


class TestDashboardHTMLStructure(unittest.TestCase):
    """Verify the dashboard HTML file has required elements."""

    @classmethod
    def setUpClass(cls):
        html_path = DASHBOARD_DIR / "index.html"
        if html_path.exists():
            cls.html_content = html_path.read_text()
        else:
            cls.html_content = ""

    def test_html_file_exists(self):
        self.assertTrue(
            (DASHBOARD_DIR / "index.html").exists(),
            "dashboard/index.html must exist",
        )

    def test_has_doctype(self):
        self.assertIn("<!DOCTYPE html>", self.html_content)

    def test_has_charset(self):
        self.assertIn('charset="UTF-8"', self.html_content)

    def test_has_viewport_meta(self):
        self.assertIn("viewport", self.html_content)

    def test_has_chart_js_dependency(self):
        self.assertIn("chart.js", self.html_content.lower())

    def test_has_theme_support(self):
        self.assertIn("data-theme", self.html_content)
        self.assertIn("toggleTheme", self.html_content)

    def test_has_accessibility_attributes(self):
        self.assertIn('role="status"', self.html_content)
        self.assertIn("aria-live", self.html_content)
        self.assertIn("aria-label", self.html_content)

    def test_has_responsive_design(self):
        self.assertIn("@media", self.html_content)

    def test_has_auto_refresh_logic(self):
        self.assertIn("setInterval", self.html_content)
        self.assertIn("visibilitychange", self.html_content)

    def test_has_error_handling(self):
        self.assertIn("error-banner", self.html_content)
        self.assertIn("catch", self.html_content)

    def test_has_loading_skeletons(self):
        self.assertIn("skeleton", self.html_content)

    def test_has_print_stylesheet(self):
        self.assertIn("@media print", self.html_content)

    def test_has_reduced_motion_support(self):
        self.assertIn("prefers-reduced-motion", self.html_content)


if __name__ == "__main__":
    unittest.main()