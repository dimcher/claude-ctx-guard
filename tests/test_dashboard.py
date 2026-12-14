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
        assert len(result) == 2
        assert result[0] == {"a": 1}
        assert result[1] == {"b": 2}

    def test_skips_malformed_lines(self):
        with tempfile.NamedTemporaryFile(mode="w", suffix=".jsonl", delete=False) as f:
            f.write('{"valid": true}\n{bad json\n{"also_valid": 42}\n')
            f.flush()
            result = server.read_jsonl(Path(f.name))
        os.unlink(f.name)
        assert len(result) == 2
        assert result[0]["valid"]
        assert result[1]["also_valid"] == 42

    def test_skips_empty_lines(self):
        with tempfile.NamedTemporaryFile(mode="w", suffix=".jsonl", delete=False) as f:
            f.write('\n{"x": 1}\n\n{"y": 2}\n\n')
            f.flush()
            result = server.read_jsonl(Path(f.name))
        os.unlink(f.name)
        assert len(result) == 2

    def test_returns_empty_for_missing_file(self):
        result = server.read_jsonl(Path("/nonexistent/path/file.jsonl"))
        assert result == []

    def test_returns_empty_for_empty_file(self):
        with tempfile.NamedTemporaryFile(mode="w", suffix=".jsonl", delete=False) as f:
            f.write("")
            f.flush()
            result = server.read_jsonl(Path(f.name))
        os.unlink(f.name)
        assert result == []


class TestComputeStats(unittest.TestCase):
    """Test aggregate statistics computation."""

    def test_empty_inputs(self):
        stats = server.compute_stats([], [])
        assert stats["log_entries"] == 0
        assert stats["session_outcomes"] == 0
        assert stats["tokens"]["avg"] == 0
        assert stats["compaction"]["total_compacted"] == 0
        assert stats["idle_compact"]["total_invocations"] == 0
        assert "generated_at" in stats

    def test_hook_stats_counting(self):
        log_entries = [
            {"hook": "idle-compact", "result": "sent"},
            {"hook": "idle-compact", "result": "skipped"},
            {"hook": "idle-compact", "result": "error"},
            {"hook": "bash-budget", "result": "ok"},
            {"hook": "bash-budget", "result": "ok"},
        ]
        stats = server.compute_stats(log_entries, [])
        assert stats["hooks"]["idle-compact"]["total"] == 3
        assert stats["hooks"]["idle-compact"]["errors"] == 1
        assert stats["hooks"]["bash-budget"]["total"] == 2
        assert stats["hooks"]["bash-budget"]["errors"] == 0

    def test_token_statistics(self):
        outcomes = [
            {"tokens": 50000},
            {"tokens": 80000},
            {"tokens": 100000},
            {"tokens": 0},  # should be excluded from avg/max
        ]
        stats = server.compute_stats([], outcomes)
        assert stats["tokens"]["avg"] == 76667  # (50k+80k+100k)/3 rounded
        assert stats["tokens"]["max"] == 100000
        assert stats["tokens"]["data_points"] == 3

    def test_compaction_savings(self):
        outcomes = [
            {"tokens": 100000, "post_tokens": 40000, "compacted": True},
            {"tokens": 80000, "post_tokens": 30000, "compacted": True},
            {"tokens": 50000, "compacted": False},  # no post_tokens
        ]
        stats = server.compute_stats([], outcomes)
        assert stats["compaction"]["total_compacted"] == 2
        assert stats["compaction"]["total_savings"] == 110000  # 60k + 50k
        assert stats["compaction"]["avg_savings"] == 55000
        assert stats["compaction"]["max_savings"] == 60000
        assert stats["compaction"]["savings_data_points"] == 2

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
        assert stats["idle_compact"]["total_invocations"] == 5
        assert stats["idle_compact"]["sent"] == 2
        assert stats["idle_compact"]["confirmed"] == 1
        assert stats["idle_compact"]["skipped"] == 2
        assert stats["idle_compact"]["confirmation_rate"] == 50.0

    def test_confirmation_rate_zero_when_no_sends(self):
        log_entries = [
            {"hook": "idle-compact", "result": "skipped"},
        ]
        stats = server.compute_stats(log_entries, [])
        assert stats["idle_compact"]["confirmation_rate"] == 0

    def test_error_types_counted(self):
        log_entries = [
            {"hook": "idle-compact", "result": "error"},
            {"hook": "idle-compact", "result": "worker-error"},
            {"hook": "idle-compact", "result": "worker-error-after-send"},
            {"hook": "idle-compact", "result": "sent"},
        ]
        stats = server.compute_stats(log_entries, [])
        assert stats["hooks"]["idle-compact"]["errors"] == 3


class TestComputeTimeline(unittest.TestCase):
    """Test time-series data computation for charts."""

    def test_empty_inputs(self):
        timeline = server.compute_timeline([], [])
        assert timeline["token_timeline"] == []
        assert timeline["compact_events"] == []
        assert timeline["hourly_activity"] == {}

    def test_token_timeline_sorted_by_timestamp(self):
        outcomes = [
            {"ts": 1700000300, "tokens": 80000, "compacted": False},
            {"ts": 1700000100, "tokens": 50000, "compacted": False},
            {"ts": 1700000200, "tokens": 60000, "compacted": True, "post_tokens": 30000},
        ]
        timeline = server.compute_timeline([], outcomes)
        assert len(timeline["token_timeline"]) == 3
        assert timeline["token_timeline"][0]["ts"] == 1700000100
        assert timeline["token_timeline"][1]["ts"] == 1700000200
        assert timeline["token_timeline"][2]["ts"] == 1700000300

    def test_token_timeline_excludes_zero_tokens(self):
        outcomes = [
            {"ts": 1700000100, "tokens": 0},
            {"ts": 1700000200, "tokens": 50000},
        ]
        timeline = server.compute_timeline([], outcomes)
        assert len(timeline["token_timeline"]) == 1
        assert timeline["token_timeline"][0]["tokens"] == 50000

    def test_compact_events_only_for_confirmed(self):
        outcomes = [
            {"ts": 1700000100, "tokens": 100000, "post_tokens": 40000, "compacted": True},
            {"ts": 1700000200, "tokens": 80000, "compacted": False},
            {"ts": 1700000300, "tokens": 90000, "compacted": True},  # missing post_tokens
        ]
        timeline = server.compute_timeline([], outcomes)
        assert len(timeline["compact_events"]) == 1
        assert timeline["compact_events"][0]["pre"] == 100000
        assert timeline["compact_events"][0]["post"] == 40000
        assert timeline["compact_events"][0]["saved"] == 60000

    def test_hourly_activity_bucketing(self):
        log_entries = [
            {"ts": 1700000100, "hook": "idle-compact"},  # same hour
            {"ts": 1700000200, "hook": "idle-compact"},  # same hour
            {"ts": 1700003700, "hook": "bash-budget"},  # next hour
        ]
        timeline = server.compute_timeline(log_entries, [])
        hours = sorted(timeline["hourly_activity"].keys())
        assert len(hours) == 2
        first_hour = hours[0]
        assert timeline["hourly_activity"][first_hour]["idle-compact"] == 2

    def test_entries_without_timestamp_skipped(self):
        log_entries = [
            {"hook": "idle-compact"},  # no ts
            {"ts": 1700000100, "hook": "bash-budget"},
        ]
        timeline = server.compute_timeline(log_entries, [])
        total = sum(sum(v.values()) for v in timeline["hourly_activity"].values())
        assert total == 1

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
        assert len(traj) == 2
        # Keys are truncated to 12 chars
        assert "aaa111bbb222" in traj
        assert "ccc333ddd444" in traj
        # Each session's points are sorted by timestamp
        assert len(traj["aaa111bbb222"]) == 2
        assert traj["aaa111bbb222"][0]["tokens"] == 50000
        assert traj["aaa111bbb222"][1]["tokens"] == 60000
        assert len(traj["ccc333ddd444"]) == 2
        assert traj["ccc333ddd444"][0]["tokens"] == 80000
        assert traj["ccc333ddd444"][1]["tokens"] == 90000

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
        assert len(timeline["token_timeline"]) == 2
        # Only one session in trajectories
        assert len(timeline["session_trajectories"]) == 1
        assert "abc123def456" in timeline["session_trajectories"]

    def test_session_trajectories_short_id_truncation(self):
        """Session IDs longer than 12 chars are truncated; short IDs kept as-is."""
        import time

        now = time.time()
        outcomes = [
            {"ts": now - 200, "tokens": 50000, "session_id": "ab"},
            {"ts": now - 100, "tokens": 60000, "session_id": "abcdefghijklmn"},
        ]
        timeline = server.compute_timeline([], outcomes)
        traj = timeline["session_trajectories"]
        assert "ab" in traj  # short ID kept as-is
        assert "abcdefghijkl" in traj  # long ID truncated to 12

    def test_cache_ratio_timeline(self):
        """Cache ratio timeline is populated from skipped-cache log entries."""
        log_entries = [
            {"ts": 1700000100, "result": "skipped-cache", "cache_ratio": 0.92},
            {"ts": 1700000200, "result": "sent"},  # no cache_ratio
            {"ts": 1700000300, "result": "skipped-cache", "cache_ratio": 0.88},
        ]
        timeline = server.compute_timeline(log_entries, [])
        crt = timeline["cache_ratio_timeline"]
        assert len(crt) == 2
        assert crt[0]["ratio"] == 0.92
        assert crt[1]["ratio"] == 0.88
        # Sorted by timestamp
        assert crt[0]["ts"] <= crt[1]["ts"]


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
        assert status == 200
        assert "text/html" in content_type
        assert b"ctx-guard Dashboard" in body
        assert b"chart.js" in body.lower()

    def test_stats_api_returns_json(self):
        status, content_type, body = self._get("/api/stats")
        assert status == 200
        assert "application/json" in content_type
        data = json.loads(body)
        assert "log_entries" in data
        assert "session_outcomes" in data
        assert "hooks" in data
        assert "tokens" in data
        assert "compaction" in data
        assert "idle_compact" in data
        assert "generated_at" in data

    def test_timeline_api_returns_json(self):
        status, content_type, body = self._get("/api/timeline")
        assert status == 200
        assert "application/json" in content_type
        data = json.loads(body)
        assert "token_timeline" in data
        assert "compact_events" in data
        assert "hourly_activity" in data

    def test_stats_api_has_cors_header(self):
        """CORS header is set only for localhost origins (not wildcard *)."""
        conn = HTTPConnection("127.0.0.1", self.port, timeout=5)
        conn.request("GET", "/api/stats", headers={"Origin": f"http://localhost:{self.port}"})
        resp = conn.getresponse()
        cors = resp.getheader("Access-Control-Allow-Origin")
        resp.read()
        conn.close()
        assert cors == f"http://localhost:{self.port}"

    def test_unknown_path_returns_404_or_default(self):
        status, _, _ = self._get("/nonexistent/path")
        # SimpleHTTPRequestHandler returns 404 for unknown paths
        assert status in [404, 200]  # 200 if directory listing enabled

    def test_index_html_alias(self):
        status_root, _, body_root = self._get("/")
        status_index, _, body_index = self._get("/index.html")
        assert status_root == status_index
        assert body_root == body_index


class TestConfigPostSecurity(unittest.TestCase):
    """Config saves must reject cross-site, rebinding and malformed requests."""

    @classmethod
    def setUpClass(cls):
        cls.server = server.HTTPServer(("127.0.0.1", 0), server.DashboardHandler)
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()

    def setUp(self):
        from unittest import mock

        self.home = tempfile.mkdtemp()
        patcher = mock.patch.dict(os.environ, {"HOME": self.home})
        patcher.start()
        self.addCleanup(patcher.stop)

    def _saved_config(self):
        path = Path(self.home) / ".claude" / "context-guard" / "config.json"
        return json.loads(path.read_text()) if path.exists() else {}

    def _post(self, body, headers=None, host=None):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=5)
        merged = {"Content-Type": "application/json", "Host": host or f"127.0.0.1:{self.port}"}
        merged.update(headers or {})
        conn.request("POST", "/api/config", body=body, headers=merged)
        resp = conn.getresponse()
        resp.read()
        conn.close()
        return resp.status

    def test_cross_origin_post_is_forbidden_and_config_unchanged(self):
        status = self._post(
            '{"idle_compact_wait": 60}',
            headers={"Origin": "http://evil.example", "Content-Type": "text/plain"},
        )
        assert status == 403
        assert self._saved_config() == {}

    def test_lookalike_localhost_origin_is_forbidden(self):
        status = self._post(
            '{"idle_compact_wait": 60}',
            headers={"Origin": f"http://localhost:{self.port}.evil.com"},
        )
        assert status == 403
        assert self._saved_config() == {}

    def test_rebound_host_is_forbidden(self):
        status = self._post('{"idle_compact_wait": 60}', host=f"evil.example:{self.port}")
        assert status == 403
        assert self._saved_config() == {}

    def test_rebound_host_is_forbidden_on_get(self):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=5)
        conn.request("GET", "/api/stats", headers={"Host": f"evil.example:{self.port}"})
        resp = conn.getresponse()
        resp.read()
        conn.close()
        assert resp.status == 403

    def test_text_plain_is_unsupported_media_type(self):
        status = self._post('{"idle_compact_wait": 60}', headers={"Content-Type": "text/plain"})
        assert status == 415
        assert self._saved_config() == {}

    def test_same_origin_json_post_succeeds(self):
        status = self._post(
            '{"idle_compact_wait": 60}',
            headers={"Origin": f"http://localhost:{self.port}"},
            host=f"localhost:{self.port}",
        )
        assert status == 200
        assert self._saved_config() == {"idle_compact_wait": 60}

    def test_non_numeric_content_length_is_bad_request(self):
        status = self._post("{}", headers={"Content-Length": "abc"})
        assert status == 400

    def test_string_value_for_numeric_setting_is_bad_request(self):
        status = self._post('{"idle_compact_wait": "60"}')
        assert status == 400
        assert self._saved_config() == {}

    def _assert_rejected_and_config_valid(self, body):
        assert self._post(body) == 400
        assert self._saved_config() == {}

    def test_non_finite_numbers_are_bad_request(self):
        for key in ("idle_compact_tokens", "idle_compact_cache_ratio"):
            for literal in ("1e999", "-1e999", "NaN", "Infinity", "-Infinity"):
                with self.subTest(key=key, literal=literal):
                    self._assert_rejected_and_config_valid('{"%s": %s}' % (key, literal))

    def test_boolean_for_numeric_setting_is_bad_request(self):
        self._assert_rejected_and_config_valid('{"idle_compact_wait": true}')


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
        assert (DASHBOARD_DIR / "index.html").exists(), "dashboard/index.html must exist"

    def test_has_doctype(self):
        assert "<!DOCTYPE html>" in self.html_content

    def test_has_charset(self):
        assert 'charset="UTF-8"' in self.html_content

    def test_has_viewport_meta(self):
        assert "viewport" in self.html_content

    def test_has_chart_js_dependency(self):
        assert "chart.js" in self.html_content.lower()

    def test_has_theme_support(self):
        assert "data-theme" in self.html_content
        assert "toggleTheme" in self.html_content

    def test_has_accessibility_attributes(self):
        assert 'role="status"' in self.html_content
        assert "aria-live" in self.html_content
        assert "aria-label" in self.html_content

    def test_has_responsive_design(self):
        assert "@media" in self.html_content

    def test_has_auto_refresh_logic(self):
        # Dashboard uses SSE (EventSource) for live updates, not setInterval
        assert "EventSource" in self.html_content or "main.js" in self.html_content

    def test_has_error_handling(self):
        assert "error-banner" in self.html_content
        # Error handling logic is in bundled main.js; verify the banner element exists
        assert 'role="alert"' in self.html_content

    def test_has_loading_skeletons(self):
        assert "skeleton" in self.html_content

    def test_has_print_stylesheet(self):
        assert "@media print" in self.html_content

    def test_has_reduced_motion_support(self):
        assert "prefers-reduced-motion" in self.html_content


if __name__ == "__main__":
    unittest.main()
