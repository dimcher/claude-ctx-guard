"""Tests for the ctx-guard dashboard server and API endpoints."""

import ast
import json
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from datetime import datetime, timezone
from http.client import HTTPConnection
from pathlib import Path
from unittest import mock

# Add dashboard directory to path so we can import server module
DASHBOARD_DIR = Path(__file__).resolve().parent.parent / "dashboard"
sys.path.insert(0, str(DASHBOARD_DIR))

import server

REPO_DIR = DASHBOARD_DIR.parent
MAIN_TS = DASHBOARD_DIR / "src" / "main.ts"
MONITOR_HTML = REPO_DIR / "desktop" / "src" / "monitor.html"


class StateDirTestCase(unittest.TestCase):
    """Points the server at an empty temporary state directory for each test."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.state_dir = Path(self._tmp.name).resolve()
        for name, value in {
            "STATE_DIR": self.state_dir,
            "LOG_FILE": self.state_dir / "log.jsonl",
            "OUTCOMES_FILE": self.state_dir / "session-outcomes.jsonl",
        }.items():
            patcher = mock.patch.object(server, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        server._caches.clear()
        self.addCleanup(server._caches.clear)
        self.sessions_dir = self.state_dir / "claude-sessions"
        patcher = mock.patch.object(server, "_sessions_dir", return_value=str(self.sessions_dir))
        patcher.start()
        self.addCleanup(patcher.stop)
        server._session_state_cache.update(key=None, at=0.0)

    def write_jsonl(self, name, rows, mode="w"):
        path = self.state_dir / name
        with open(path, mode) as f:
            for row in rows:
                f.write(json.dumps(row) + "\n")
        return path


class TestLiveTailTokens(StateDirTestCase):
    """The popover's current tokens come from the transcript tail, not the last Stop."""

    def setUp(self):
        super().setUp()
        self.projects = self.state_dir / "projects"
        self.projects.mkdir()
        patcher = mock.patch.object(server, "PROJECTS_DIR", self.projects)
        patcher.start()
        self.addCleanup(patcher.stop)

    def write_transcript(self, session_id, lines):
        folder = self.projects / "proj"
        folder.mkdir(exist_ok=True)
        path = folder / f"{session_id}.jsonl"
        path.write_text("".join(json.dumps(line) + "\n" for line in lines))
        return path

    def usage_line(self, tokens, sidechain=False, model="claude-opus-4-8"):
        return {
            "type": "assistant",
            "isSidechain": sidechain,
            "message": {
                "model": model,
                "usage": {
                    "input_tokens": tokens,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0,
                },
            },
        }

    def test_reads_latest_main_thread_usage(self):
        sid = "11111111-2222-3333-4444-555555555555"
        self.write_transcript(sid, [self.usage_line(1000), self.usage_line(42000)])
        result = server._live_tail_tokens(sid)
        assert result is not None
        assert result[1] == 42000

    def test_skips_sidechain_and_synthetic_calls(self):
        sid = "11111111-2222-3333-4444-555555555555"
        self.write_transcript(
            sid,
            [
                self.usage_line(30000),
                self.usage_line(99999, sidechain=True),
                self.usage_line(88888, model="<synthetic>"),
            ],
        )
        assert server._live_tail_tokens(sid)[1] == 30000

    def test_compact_boundary_after_last_call_reads_zero(self):
        sid = "11111111-2222-3333-4444-555555555555"
        self.write_transcript(
            sid,
            [
                self.usage_line(90000),
                {"type": "system", "subtype": "compact_boundary"},
            ],
        )
        assert server._live_tail_tokens(sid)[1] == 0

    def test_unknown_session_has_no_live_tail(self):
        assert server._live_tail_tokens("11111111-2222-3333-4444-555555555555") is None


class TestReadJsonl(StateDirTestCase):
    """Test JSONL file reading with various edge cases."""

    def write_raw(self, text):
        path = self.state_dir / "x.jsonl"
        path.write_text(text)
        return path

    def test_reads_valid_jsonl(self):
        result = server.read_jsonl(self.write_raw('{"a": 1}\n{"b": 2}\n'))
        assert len(result) == 2
        assert result[0] == {"a": 1}
        assert result[1] == {"b": 2}

    def test_skips_malformed_lines(self):
        result = server.read_jsonl(
            self.write_raw('{"valid": true}\n{bad json\n{"also_valid": 42}\n')
        )
        assert len(result) == 2
        assert result[0]["valid"]
        assert result[1]["also_valid"] == 42

    def test_skips_empty_lines(self):
        result = server.read_jsonl(self.write_raw('\n{"x": 1}\n\n{"y": 2}\n\n'))
        assert len(result) == 2

    def test_returns_empty_for_missing_file(self):
        result = server.read_jsonl(self.state_dir / "missing.jsonl")
        assert result == []

    def test_returns_empty_for_empty_file(self):
        assert server.read_jsonl(self.write_raw("")) == []


class TestPython38Compat(unittest.TestCase):
    """server.py must import on Python 3.8 and 3.9, which the tray falls back to."""

    def setUp(self):
        self.source = (DASHBOARD_DIR / "server.py").read_text()

    def test_parses_with_python_38_grammar(self):
        ast.parse(self.source, feature_version=(3, 8))

    def test_defers_annotation_evaluation(self):
        tree = ast.parse(self.source)
        body = [n for n in tree.body if not isinstance(n, ast.Expr)]
        first = body[0]
        assert isinstance(first, ast.ImportFrom)
        assert first.module == "__future__"
        assert [a.name for a in first.names] == ["annotations"]


class TestValidatePath(StateDirTestCase):
    def test_allows_file_inside_state_dir(self):
        path = self.write_jsonl("log.jsonl", [{"a": 1}])
        assert server._validate_path(path) == path

    def test_rejects_file_outside_state_dir(self):
        with tempfile.NamedTemporaryFile(suffix=".jsonl") as outside:
            assert server._validate_path(Path(outside.name)) is None

    def test_rejects_symlink_escaping_state_dir(self):
        with tempfile.NamedTemporaryFile(suffix=".jsonl") as outside:
            link = self.state_dir / "link.jsonl"
            link.symlink_to(outside.name)
            assert server._validate_path(link) is None

    def test_read_jsonl_ignores_file_outside_state_dir(self):
        with tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False) as outside:
            outside.write('{"a": 1}\n')
        self.addCleanup(os.unlink, outside.name)
        assert server.read_jsonl(Path(outside.name)) == []

    def test_static_root_is_checked_against_its_own_root(self):
        bundle = server.DASHBOARD_DIST / "main.js"
        assert server._validate_path(bundle, server.DASHBOARD_DIST) == bundle.resolve()
        assert server._validate_path(bundle) is None


class TestCachedJsonl(StateDirTestCase):
    def parsed_lines(self, path, action):
        real_loads = json.loads
        with mock.patch.object(server.json, "loads", side_effect=real_loads) as spy:
            action()
        return spy.call_count

    def test_unchanged_file_is_not_parsed_again(self):
        path = self.write_jsonl("log.jsonl", [{"i": 1}, {"i": 2}])
        assert len(server.cached_records(path)) == 2
        calls = self.parsed_lines(path, lambda: server.cached_records(path))
        assert calls == 0

    def test_only_appended_lines_are_parsed(self):
        path = self.write_jsonl("log.jsonl", [{"i": 1}, {"i": 2}])
        server.cached_records(path)
        self.write_jsonl("log.jsonl", [{"i": 3}], mode="a")
        calls = self.parsed_lines(path, lambda: server.cached_records(path))
        assert calls == 1
        assert [r["i"] for r in server.cached_records(path)] == [1, 2, 3]

    def test_partial_trailing_line_waits_for_newline(self):
        path = self.write_jsonl("log.jsonl", [{"i": 1}])
        with open(path, "a") as f:
            f.write('{"i": ')
        assert len(server.cached_records(path)) == 1
        with open(path, "a") as f:
            f.write("2}\n")
        assert [r["i"] for r in server.cached_records(path)] == [1, 2]

    def test_truncated_file_is_reread_from_start(self):
        path = self.write_jsonl("log.jsonl", [{"i": 1}, {"i": 2}, {"i": 3}])
        server.cached_records(path)
        self.write_jsonl("log.jsonl", [{"i": 9}])
        assert [r["i"] for r in server.cached_records(path)] == [9]

    def test_missing_file_gives_empty_list(self):
        assert server.cached_records(self.state_dir / "log.jsonl") == []

    def test_deleted_file_drops_its_records(self):
        path = self.write_jsonl("log.jsonl", [{"i": 1}])
        assert len(server.cached_records(path)) == 1
        path.unlink()
        assert server.cached_records(path) == []


class TestDaysFilter(StateDirTestCase):
    NOW = 1_800_000_000

    def test_parse_days(self):
        assert server.parse_days("days=3") == 3
        assert server.parse_days("") == 0
        assert server.parse_days("days=abc") == 0
        assert server.parse_days("days=-1") == 0
        assert server.parse_days("days=%C2%B2") == 0
        assert server.parse_days("days=99999999") == server.MAX_FILTER_DAYS

    def test_filter_recent_drops_old_and_untimed_records(self):
        rows = [
            {"ts": self.NOW - 3600},
            {"ts": self.NOW - 3 * 86400},
            {"hook": "no-ts"},
        ]
        kept = server.filter_recent(rows, 1, now=self.NOW)
        assert kept == [rows[0]]

    def test_zero_days_keeps_everything(self):
        rows = [{"ts": 1}, {"hook": "no-ts"}]
        assert server.filter_recent(rows, 0, now=self.NOW) == rows

    def test_window_filters_every_section_not_only_timeline(self):
        now = time.time()
        old, fresh = now - 5 * 86400, now - 60
        self.write_jsonl(
            "log.jsonl",
            [
                {"ts": old, "hook": "old-hook", "result": "error", "error": "boom"},
                {"ts": fresh, "hook": "new-hook", "result": "sent"},
                {"ts": old, "hook": "idle-compact", "result": "sent"},
                {"ts": fresh, "hook": "idle-compact", "result": "compact-confirmed"},
            ],
        )
        self.write_jsonl(
            "session-outcomes.jsonl",
            [
                {
                    "ts": old,
                    "tokens": 100000,
                    "session_id": "a",
                    "compacted": True,
                    "post_tokens": 40000,
                },
                {"ts": fresh, "tokens": 50000, "session_id": "b"},
            ],
        )
        stats = server.compute_stats(*server.load_window(1))
        assert set(stats["hooks"]) == {"new-hook", "idle-compact"}
        assert stats["log_entries"] == 2
        assert stats["session_outcomes"] == 1
        assert stats["compaction"]["total_compacted"] == 0
        assert stats["idle_compact"]["sent"] == 0
        assert stats["idle_compact"]["confirmed"] == 1
        timeline = server.compute_timeline(*server.load_window(1))
        assert len(timeline["token_timeline"]) == 1
        everything = server.compute_stats(*server.load_window(0))
        assert everything["log_entries"] == 4
        assert everything["compaction"]["total_compacted"] == 1


class TestLocalTimeBuckets(unittest.TestCase):
    """Hour and minute buckets use the machine's local time, as the browser does."""

    def setUp(self):
        self._old_tz = os.environ.get("TZ")
        os.environ["TZ"] = "Asia/Kolkata"
        time.tzset()
        self.addCleanup(self._restore_tz)

    def _restore_tz(self):
        if self._old_tz is None:
            os.environ.pop("TZ", None)
        else:
            os.environ["TZ"] = self._old_tz
        time.tzset()

    def test_hour_bucket_follows_local_timezone(self):
        utc_midnight = 1_700_006_400
        timeline = server.compute_timeline([{"ts": utc_midnight, "hook": "h"}], [])
        assert list(timeline["hourly_activity"]) == ["2023-11-15 05:00"]
        assert list(timeline["minute_activity"]) == ["2023-11-15 05:30"]


class TestShutdown(unittest.TestCase):
    def free_port(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            return sock.getsockname()[1]

    def wait_until_serving(self, port, proc):
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                self.fail(f"server exited early: {proc.stderr.read()!r}")
            try:
                socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
                return
            except OSError:
                time.sleep(0.1)
        self.fail("server never started")

    def start_server(self):
        port = self.free_port()
        home = tempfile.mkdtemp()
        env = {**os.environ, "HOME": home}
        proc = subprocess.Popen(
            [sys.executable, str(DASHBOARD_DIR / "server.py"), "--port", str(port)],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.addCleanup(proc.kill)
        self.addCleanup(proc.stderr.close)
        self.wait_until_serving(port, proc)
        return proc, port

    def assert_exits_on(self, sig):
        proc, _ = self.start_server()
        proc.send_signal(sig)
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.fail(f"server ignored {sig.name} for 5 seconds")
        assert proc.returncode == 0

    def test_sigterm_stops_the_server(self):
        self.assert_exits_on(signal.SIGTERM)

    def test_sigint_stops_the_server(self):
        self.assert_exits_on(signal.SIGINT)

    def test_sigterm_stops_server_with_open_sse_connection(self):
        proc, port = self.start_server()
        with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
            sock.sendall(f"GET /api/live HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n".encode())
            sock.recv(65536)
            proc.send_signal(signal.SIGTERM)
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                self.fail("server ignored SIGTERM with an SSE client connected")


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

    def test_regret_records_are_not_counted_as_compactions(self):
        outcomes = [
            {
                "ts": 1000,
                "session_id": "s1",
                "tokens": 160000,
                "post_tokens": 30000,
                "compacted": True,
                "decision": "sent",
            },
            {
                "ts": 2000,
                "session_id": "s1",
                "tokens": 90000,
                "compacted": True,
                "decision": "regret",
                "regret": 0.04,
            },
        ]
        data = server.compute_dashboard_data([], outcomes)
        assert data["stats"]["compaction"]["total_compacted"] == 1
        assert [p["ts"] for p in data["timeline"]["token_timeline"] if p["compacted"]] == [1000]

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


class TestImplicitCompactionDedup(unittest.TestCase):
    """A drop that follows a logged compaction is the same compaction, not a second one."""

    def reading(self, ts, tokens, **extra):
        return {"ts": ts, "session_id": "s1", "tokens": tokens, **extra}

    def compaction(self, outcomes):
        return server.compute_stats([], outcomes)["compaction"]

    def test_drop_minutes_after_a_logged_compaction_is_counted_once(self):
        outcomes = [
            self.reading(1000, 150000, compacted=True, decision="sent", post_tokens=40000),
            self.reading(1000 + 300, 40000),
        ]
        stats = self.compaction(outcomes)
        assert stats["total_compacted"] == 1
        assert stats["total_savings"] == 110000

    def test_live_totals_take_the_drops_savings_for_a_logged_compaction_without_post_tokens(self):
        outcomes = [
            self.reading(1000, 150000, compacted=True, decision="sent"),
            self.reading(1000 + 180, 40000),
        ]
        stats = server.live_dashboard_data([], outcomes)["stats"]["compaction"]
        assert stats["total_compacted"] == 1
        assert stats["total_savings"] == 110000
        assert stats["savings_data_points"] == 1

    def test_logged_compaction_with_post_tokens_keeps_its_own_savings_not_the_drops(self):
        outcomes = [
            self.reading(1000, 150000, compacted=True, decision="sent", post_tokens=100000),
            self.reading(1000 + 120, 40000),
        ]
        stats = self.compaction(outcomes)
        assert stats["total_compacted"] == 1
        assert stats["total_savings"] == 50000

    def test_logged_compaction_without_post_tokens_still_absorbs_the_drop(self):
        outcomes = [
            self.reading(1000, 150000, compacted=True, decision="sent"),
            self.reading(1000 + 180, 40000),
        ]
        stats = self.compaction(outcomes)
        assert stats["total_compacted"] == 1
        assert stats["total_savings"] == 110000
        assert stats["savings_data_points"] == 1

    def test_logged_compaction_inside_the_gap_absorbs_the_drop(self):
        outcomes = [
            self.reading(1000, 150000),
            self.reading(1100, 150000, compacted=True, decision="sent", post_tokens=40000),
            self.reading(1000 + 500, 40000),
        ]
        stats = self.compaction(outcomes)
        assert stats["total_compacted"] == 1
        assert stats["total_savings"] == 110000

    def test_drop_well_after_a_logged_compaction_is_a_second_compaction(self):
        outcomes = [
            self.reading(1000, 150000, compacted=True, decision="sent", post_tokens=40000),
            self.reading(1100, 40000),
            self.reading(3000, 150000),
            self.reading(3100, 40000),
        ]
        stats = self.compaction(outcomes)
        assert stats["total_compacted"] == 2
        assert stats["total_savings"] == 220000

    def test_logged_compaction_in_another_session_does_not_absorb_the_drop(self):
        outcomes = [
            self.reading(1000, 150000, compacted=True, decision="sent", post_tokens=40000),
            {"ts": 1100, "session_id": "s2", "tokens": 150000},
            {"ts": 1200, "session_id": "s2", "tokens": 40000},
        ]
        assert self.compaction(outcomes)["total_compacted"] == 2


class TestImplicitCompactionOrder(unittest.TestCase):
    """Readings that arrive out of order are put in time order before drops are looked for."""

    def stats(self, readings):
        outcomes = [{"ts": ts, "session_id": "s1", "tokens": tokens} for ts, tokens in readings]
        return server.compute_stats([], outcomes)["compaction"]

    def test_reading_out_of_order_in_the_middle_is_sorted_first(self):
        stats = self.stats([(1000, 150000), (1200, 148000), (1100, 60000)])
        assert stats["total_compacted"] == 1
        assert stats["total_savings"] == 90000
        assert stats["events"][0]["start_ts"] == 1000
        assert stats["events"][0]["ts"] == 1100

    def test_readings_already_in_order_are_left_alone(self):
        stats = self.stats([(1000, 150000), (1100, 60000), (1200, 61000)])
        assert stats["total_savings"] == 90000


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
        cls.server = server.HTTPServer(("127.0.0.1", 0), server.DashboardHandler)
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()
        time.sleep(0.3)  # Wait for server to start

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        state_dir = Path(self._tmp.name).resolve()
        for name, value in {
            "STATE_DIR": state_dir,
            "LOG_FILE": state_dir / "log.jsonl",
            "OUTCOMES_FILE": state_dir / "session-outcomes.jsonl",
        }.items():
            patcher = mock.patch.object(server, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        server._caches.clear()
        self.addCleanup(server._caches.clear)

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

    def test_health_endpoint_identifies_server(self):
        status, _, body = self._get("/api/health")
        assert status == 200
        assert json.loads(body) == {"status": "ok", "server": "ctx-guard-dashboard"}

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

    def test_bundle_is_served_at_the_path_index_html_references(self):
        referenced = re.search(
            r'<script src="(dist/[^"?]+)', (DASHBOARD_DIR / "index.html").read_text()
        )
        status, content_type, body = self._get("/" + referenced.group(1))
        assert status == 200
        assert "javascript" in content_type
        assert body == (DASHBOARD_DIR / "dist" / "main.js").read_bytes()

    def test_bundle_is_also_served_at_main_js(self):
        status, _, _ = self._get("/main.js")
        assert status == 200

    def test_days_query_limits_stats_and_timeline(self):
        now = time.time()
        log = server.LOG_FILE
        log.write_text(
            json.dumps({"ts": now - 5 * 86400, "hook": "old-hook", "result": "sent"})
            + "\n"
            + json.dumps({"ts": now - 60, "hook": "new-hook", "result": "sent"})
            + "\n"
        )
        _, _, body = self._get("/api/stats?days=1")
        assert set(json.loads(body)["hooks"]) == {"new-hook"}
        _, _, body = self._get("/api/stats")
        assert set(json.loads(body)["hooks"]) == {"new-hook", "old-hook"}
        _, _, body = self._get("/api/timeline?days=1")
        assert sum(sum(v.values()) for v in json.loads(body)["hourly_activity"].values()) == 1

    def test_csp_does_not_allow_inline_scripts(self):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=5)
        conn.request("GET", "/")
        resp = conn.getresponse()
        csp = resp.getheader("Content-Security-Policy")
        resp.read()
        conn.close()
        script_src = next(p for p in csp.split(";") if p.strip().startswith("script-src"))
        assert "'unsafe-inline'" not in script_src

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

    def test_body_over_the_cap_is_payload_too_large(self):
        status = self._post("{}", headers={"Content-Length": str(server.MAX_BODY_BYTES + 1)})
        assert status == 413
        assert self._saved_config() == {}

    def test_body_at_the_cap_is_read(self):
        padding = " " * (server.MAX_BODY_BYTES - len('{"idle_compact_wait": 60}'))
        status = self._post('{"idle_compact_wait": 60}' + padding)
        assert status == 200
        assert self._saved_config() == {"idle_compact_wait": 60}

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
        assert 'data-action="theme"' in self.html_content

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

    def test_chart_library_is_pinned_with_integrity_hash(self):
        tag = re.search(
            r'<script src="https://cdn\.jsdelivr\.net/[^>]*chart\.js@[^>]*>', self.html_content
        )
        assert tag
        assert re.search(r'integrity="sha384-[A-Za-z0-9+/]{64}"', tag.group(0))
        assert 'crossorigin="anonymous"' in tag.group(0)

    def test_bundle_url_has_no_cache_buster(self):
        assert re.search(r'<script src="dist/main\.js"></script>', self.html_content)


class TestServerBind(unittest.TestCase):
    def test_binding_does_not_look_up_the_host_name(self):
        with mock.patch.object(socket, "getfqdn", side_effect=AssertionError("reverse DNS lookup")):
            bound = server.QuietHTTPServer(("127.0.0.1", 0), server.DashboardHandler)
        self.addCleanup(bound.server_close)
        assert bound.server_name == "127.0.0.1"
        assert bound.server_port == bound.server_address[1]


class LiveServerTestCase(StateDirTestCase):
    """Runs the dashboard server on a free port for each test."""

    def setUp(self):
        super().setUp()
        self.server = server.QuietHTTPServer(("127.0.0.1", 0), server.DashboardHandler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(server._shutdown_event.clear)
        self.addCleanup(self.stop_server)

    def stop_server(self):
        server._shutdown_event.set()
        self.server.shutdown()

    def first_event(self, query):
        port = self.server.server_address[1]
        with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
            sock.sendall(
                f"GET /api/live{query} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n".encode()
            )
            received = b""
            while b"\n\n" not in received.split(b"data: ", 1)[-1]:
                received += sock.recv(65536)
        payload = received.split(b"data: ", 1)[1].split(b"\n\n", 1)[0]
        return json.loads(payload)


class TestLiveStream(LiveServerTestCase):
    def test_days_query_limits_live_stream(self):
        now = time.time()
        self.write_jsonl(
            "log.jsonl",
            [
                {"ts": now - 5 * 86400, "hook": "old-hook", "result": "sent"},
                {"ts": now - 60, "hook": "new-hook", "result": "sent"},
            ],
        )
        assert set(self.first_event("?days=1")["stats"]["hooks"]) == {"new-hook"}
        assert set(self.first_event("")["stats"]["hooks"]) == {"new-hook", "old-hook"}


class TestInfoApi(LiveServerTestCase):
    def setUp(self):
        super().setUp()
        patcher = mock.patch.object(server.Path, "home", return_value=self.state_dir)
        patcher.start()
        self.addCleanup(patcher.stop)

    def get_info(self, host=None):
        port = self.server.server_address[1]
        conn = HTTPConnection("127.0.0.1", port, timeout=5)
        self.addCleanup(conn.close)
        conn.request("GET", "/api/info", headers={"Host": host or f"127.0.0.1:{port}"})
        return conn.getresponse()

    def files_by_name(self):
        return {f["name"]: f for f in json.loads(self.get_info().read())["files"]}

    def test_shape_and_key_order(self):
        info = json.loads(self.get_info().read())
        assert list(info) == [
            "server",
            "version",
            "started_at",
            "uptime_s",
            "port",
            "pid",
            "files",
        ]
        assert info["server"] == "python"
        assert info["port"] == self.server.server_address[1]
        assert info["pid"] == os.getpid()
        assert isinstance(info["started_at"], float)

    def test_missing_files_give_nulls(self):
        files = self.files_by_name()
        assert list(files) == ["log.jsonl", "session-outcomes.jsonl", "config.json"]
        for entry in files.values():
            assert entry["bytes"] is None
            assert entry["mtime"] is None
            assert list(entry) == ["name", "path", "bytes", "mtime"]

    def test_present_file_has_size_and_mtime(self):
        path = self.write_jsonl("log.jsonl", [{"ts": 1, "hook": "h", "result": "r"}])
        entry = self.files_by_name()["log.jsonl"]
        assert entry["bytes"] == path.stat().st_size
        assert entry["mtime"] == path.stat().st_mtime

    def test_home_is_shown_as_tilde(self):
        paths = [f["path"] for f in self.files_by_name().values()]
        assert paths == ["~/log.jsonl", "~/session-outcomes.jsonl", "~/config.json"]

    def test_path_outside_home_is_shown_in_full(self):
        elsewhere = Path(tempfile.gettempdir()).resolve() / "elsewhere" / "log.jsonl"
        with mock.patch.object(server.Path, "home", return_value=self.state_dir / "other"):
            assert server._display_path(elsewhere) == str(elsewhere)

    def test_version_comes_from_the_installed_version_file(self):
        assert json.loads(self.get_info().read())["version"] == "unknown"
        scripts = self.state_dir / ".claude" / "scripts"
        scripts.mkdir(parents=True)
        (scripts / "VERSION").write_text("v1.2.3\nignored\n")
        assert json.loads(self.get_info().read())["version"] == "v1.2.3"

    def test_only_the_first_line_break_ends_the_version(self):
        scripts = self.state_dir / ".claude" / "scripts"
        scripts.mkdir(parents=True)
        (scripts / "VERSION").write_bytes(b"\t4.0\r5 \x0c\nignored\n")
        assert json.loads(self.get_info().read())["version"] == "4.0\r5"

    def test_uptime_grows_and_start_time_stays(self):
        first = json.loads(self.get_info().read())
        time.sleep(0.05)
        second = json.loads(self.get_info().read())
        assert second["uptime_s"] > first["uptime_s"]
        assert second["started_at"] == first["started_at"]
        assert first["started_at"] + first["uptime_s"] <= time.time()

    def test_foreign_host_is_refused(self):
        assert self.get_info(host="evil.example").status == 403

    def test_security_headers_and_no_store(self):
        response = self.get_info()
        assert response.status == 200
        assert response.getheader("Cache-Control") == "no-store"
        assert response.getheader("X-Content-Type-Options") == "nosniff"
        assert response.getheader("Access-Control-Allow-Origin") is None

    def test_live_stream_does_not_carry_info(self):
        event = self.first_event("")
        assert "uptime_s" not in json.dumps(event)
        assert "files" not in event["stats"]


class TestHookLastTs(unittest.TestCase):
    def hooks(self, entries):
        return server.compute_stats(entries, [])["hooks"]

    def test_is_the_newest_timestamp_per_hook(self):
        hooks = self.hooks(
            [
                {"ts": 100.5, "hook": "a", "result": "sent"},
                {"ts": 300.25, "hook": "a", "result": "sent"},
                {"ts": 200, "hook": "a", "result": "sent"},
                {"ts": 50, "hook": "b", "result": "sent"},
            ]
        )
        assert hooks["a"]["last_ts"] == 300.25
        assert hooks["b"]["last_ts"] == 50

    def test_is_null_without_a_numeric_timestamp(self):
        hooks = self.hooks([{"hook": "a", "result": "x"}, {"ts": "text", "hook": "a"}])
        assert hooks["a"]["last_ts"] is None

    def test_existing_keys_are_kept(self):
        hooks = self.hooks([{"ts": 1, "hook": "a", "result": "error", "error": "boom"}])
        assert list(hooks["a"]) == [
            "total",
            "results",
            "errors",
            "last_ts",
            "last_error",
            "last_error_ts",
        ]


class TestBuiltBundleIsTracked(unittest.TestCase):
    def test_gitignore_does_not_hide_the_served_bundle(self):
        lines = (REPO_DIR / ".gitignore").read_text().splitlines()
        assert "dashboard/dist/" not in [line.strip() for line in lines]

    def test_bundle_files_exist(self):
        assert (DASHBOARD_DIR / "dist" / "main.js").is_file()
        assert (DASHBOARD_DIR / "dist" / "main.js.map").is_file()


class TestInlineHandlersRemoved(unittest.TestCase):
    def test_index_html_has_no_inline_event_handlers(self):
        html = (DASHBOARD_DIR / "index.html").read_text()
        assert not re.search(r"\son[a-z]+\s*=", html)

    def test_main_ts_builds_no_inline_event_handlers(self):
        assert not re.search(r"\son[a-z]+=\\?[\"']", MAIN_TS.read_text())


SAFE_INTERPOLATION = re.compile(r"^escapeHtml\(.*\)$", re.S)
NON_USER_INTERPOLATIONS = {
    "statsRes.status",
    "timelineRes.status",
    "errorTooltip",
    "errorCell",
    "statusText",
    "badgeClass",
    "errorRate.toFixed(1)",
}
TEMPLATE_INTERPOLATION = re.compile(r"\$\{([^{}]*(?:\([^()]*\))?[^{}]*)\}")


class TestHtmlEscaping(unittest.TestCase):
    def interpolations_in_html_templates(self, source):
        return [m.group(1).strip() for m in TEMPLATE_INTERPOLATION.finditer(source)]

    def test_main_ts_escapes_every_value_placed_in_markup(self):
        source = MAIN_TS.read_text()
        unescaped = [
            expr
            for expr in self.interpolations_in_html_templates(source)
            if not SAFE_INTERPOLATION.match(expr) and expr not in NON_USER_INTERPOLATIONS
        ]
        assert unescaped == []

    def test_main_ts_defines_escape_helper_with_quote_handling(self):
        source = MAIN_TS.read_text()
        assert "function escapeHtml" in source
        assert "&quot;" in source and "&#39;" in source

    def test_hook_name_and_last_error_are_escaped(self):
        source = MAIN_TS.read_text()
        assert "escapeHtml(name)" in source
        assert "escapeHtml(info.last_error)" in source
        assert "escapeHtml(e.session_id" in source
        assert "info.last_error.replace" not in source

    def test_settings_card_values_are_escaped(self):
        source = MAIN_TS.read_text()
        card = source[
            source.index("function settingCardHtml") : source.index("function renderSettings")
        ]
        for raw in ("info.value +", "info.source +", "label +", "desc +", "info.default !="):
            assert raw not in card.replace("escapeHtml(" + raw, "")

    def test_load_settings_error_message_is_escaped(self):
        source = MAIN_TS.read_text()
        assert "escapeHtml(e instanceof Error ? e.message : String(e))" in source

    def test_save_reloads_settings_instead_of_drawing_the_post_reply(self):
        source = MAIN_TS.read_text()
        save = source[
            source.index("async function saveSettings") : source.index("function showFeedback")
        ]
        assert "await loadSettings()" in save
        assert "renderSettings(result)" not in save

    def test_preset_highlight_is_recomputed_on_render_preset_and_input(self):
        source = MAIN_TS.read_text()
        for fn, nxt in (
            ("function renderSettings", "function settingFieldStates"),
            ("function applyPreset", "async function saveSettings"),
            ("function handleSettingInput", "document.addEventListener('click'"),
        ):
            body = source[source.index(fn) : source.index(nxt)]
            assert "highlightMatchingPreset()" in body, fn

    def test_built_bundle_contains_escape_helper(self):
        bundle = (DASHBOARD_DIR / "dist" / "main.js").read_text()
        assert "function escapeHtml" in bundle
        assert "info.last_error.replace" not in bundle

    def test_monitor_escape_helper_escapes_quotes(self):
        source = MONITOR_HTML.read_text()
        assert "createTextNode" not in source
        assert "&quot;" in source


class TestClientLoad(unittest.TestCase):
    def test_main_ts_asks_the_server_for_the_date_range(self):
        source = MAIN_TS.read_text()
        assert "?days=" in source
        assert "filterByDateRange" not in source

    def test_fallback_polling_stops_when_stream_opens_or_tab_hides(self):
        source = MAIN_TS.read_text()
        assert "function stopPolling" in source
        opened = source[source.index("source.onopen") : source.index("source.onmessage")]
        assert "stopPolling()" in opened
        assert "clearGraceTimer()" in opened
        hidden = source[source.index("visibilitychange") :]
        assert "stopPolling()" in hidden
        assert "closeStream()" in hidden

    def test_stream_errors_fall_back_to_polling_without_waiting_for_closed(self):
        source = MAIN_TS.read_text()
        errored = source[source.index("source.onerror") : source.index("source.onerror") + 600]
        assert "checkFailingStream(source)" in errored
        assert "readyState === EventSource.CLOSED" not in errored

    def test_polling_is_started_only_once(self):
        source = MAIN_TS.read_text()
        body = source[source.index("function fallbackToPolling") :]
        assert "if (pollTimer) return;" in body

    def test_monitor_pauses_polling_while_hidden(self):
        source = MONITOR_HTML.read_text()
        assert "visibilitychange" in source
        assert "clearInterval" in source
        assert "setInterval(poll" in source

    def test_monitor_only_asks_for_recent_sessions(self):
        server_rs = (REPO_DIR / "desktop" / "src-tauri" / "src" / "server.rs").read_text()
        assert "api/timeline?days=1" in server_rs
        assert "cmd_panel_data" in MONITOR_HTML.read_text()

    def test_monitor_uses_tauri_v2_invoke(self):
        source = MONITOR_HTML.read_text()
        assert "__TAURI__.invoke(" not in source
        assert "__TAURI__.core.invoke(" in source


if __name__ == "__main__":
    unittest.main()


class TestChartLinesUseCurrentSettings(LiveServerTestCase):
    """The Threshold and Ceiling lines follow the saved settings, not the last logged decision."""

    def setUp(self):
        super().setUp()
        self.home = self.state_dir / "home"
        (self.home / ".claude" / "context-guard").mkdir(parents=True)
        env = {k: v for k, v in os.environ.items() if not k.startswith("IDLE_COMPACT_")}
        env["HOME"] = str(self.home)
        patcher = mock.patch.dict(os.environ, env, clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.write_jsonl(
            "session-outcomes.jsonl",
            [
                {
                    "ts": time.time() - 60,
                    "session_id": "s1",
                    "tokens": 120000,
                    "threshold": 80000,
                    "ceiling": 150000,
                }
            ],
        )

    def save_config(self, values):
        (self.home / ".claude" / "context-guard" / "config.json").write_text(json.dumps(values))

    def stats_over_http(self):
        port = self.server.server_address[1]
        conn = HTTPConnection("127.0.0.1", port, timeout=5)
        self.addCleanup(conn.close)
        conn.request("GET", "/api/stats")
        return json.loads(conn.getresponse().read())

    def test_saved_preset_replaces_logged_lines_in_live_stream(self):
        self.save_config({"idle_compact_tokens": 40000, "idle_compact_ceiling": 80000})
        thresholds = self.first_event("")["stats"]["thresholds"]
        assert thresholds == {"threshold": 40000, "ceiling": 80000}

    def test_saved_preset_replaces_logged_lines_in_stats_api(self):
        self.save_config({"idle_compact_tokens": 40000, "idle_compact_ceiling": 80000})
        assert self.stats_over_http()["thresholds"] == {"threshold": 40000, "ceiling": 80000}

    def test_logged_lines_kept_when_nothing_is_saved(self):
        assert self.stats_over_http()["thresholds"] == {"threshold": 80000, "ceiling": 150000}

    def test_env_var_wins_over_config_json(self):
        self.save_config({"idle_compact_tokens": 40000, "idle_compact_ceiling": 80000})
        os.environ["IDLE_COMPACT_CEILING"] = "120000"
        assert self.stats_over_http()["thresholds"] == {"threshold": 40000, "ceiling": 120000}

    def test_only_saved_key_is_replaced(self):
        self.save_config({"idle_compact_ceiling": 90000})
        assert self.stats_over_http()["thresholds"] == {"threshold": 80000, "ceiling": 90000}

    def test_broken_config_module_keeps_logged_lines(self):
        with mock.patch.object(server, "CONFIG_MODULE_PATH", self.state_dir / "missing.py"):
            assert self.stats_over_http()["thresholds"] == {"threshold": 80000, "ceiling": 150000}

    def test_broken_config_module_answers_500_on_the_config_page(self):
        port = self.server.server_address[1]
        conn = HTTPConnection("127.0.0.1", port, timeout=5)
        self.addCleanup(conn.close)
        with mock.patch.object(server, "CONFIG_MODULE_PATH", self.state_dir / "missing.py"):
            conn.request("GET", "/api/config")
            response = conn.getresponse()
            body = response.read().decode()
        assert response.status == 500
        assert body.startswith("Failed to load config module")


class TestCompactionMarkers(unittest.TestCase):
    """Each compaction gets one marker on its own session line, with tokens before and after."""

    def markers(self, outcomes):
        return server.compute_dashboard_data([], outcomes)["timeline"]["compaction_markers"]

    def reading(self, ago, tokens, session="s1", **extra):
        return {"ts": time.time() - ago, "session_id": session, "tokens": tokens, **extra}

    def test_logged_post_tokens_are_the_after_value(self):
        outcomes = [self.reading(300, 160000, compacted=True, decision="sent", post_tokens=30000)]
        [marker] = self.markers(outcomes)
        assert (marker["session_id"], marker["before"], marker["after"]) == ("s1", 160000, 30000)

    def test_next_lower_reading_is_the_after_value(self):
        outcomes = [
            self.reading(300, 160000, compacted=True, decision="sent", post_tokens=0),
            self.reading(200, 40000),
        ]
        assert self.markers(outcomes)[0]["after"] == 40000

    def test_after_is_unknown_when_no_reading_shows_a_drop(self):
        outcomes = [
            self.reading(300, 160000, compacted=True, decision="sent"),
            self.reading(200, 159000),
        ]
        assert self.markers(outcomes)[0]["after"] is None

    def test_implicit_drop_is_marked_where_it_started(self):
        outcomes = [self.reading(300, 150000), self.reading(200, 50000)]
        [marker] = self.markers(outcomes)
        assert marker["ts"] == outcomes[0]["ts"]
        assert (marker["before"], marker["after"]) == (150000, 50000)

    def test_sessions_off_the_chart_get_no_marker(self):
        old = {
            "ts": 1000,
            "session_id": "old",
            "tokens": 160000,
            "compacted": True,
            "decision": "sent",
            "post_tokens": 30000,
        }
        assert self.markers([old]) == []

    def test_regret_record_gets_no_marker(self):
        outcomes = [self.reading(300, 90000, compacted=True, decision="regret", regret=0.04)]
        assert self.markers(outcomes) == []


class TestSessionTokensAfterCompaction(unittest.TestCase):
    """The tray shows what a session holds now, not the reading from before it compacted."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        no_sessions = os.path.join(folder.name, "sessions")
        patcher = mock.patch.object(server, "_sessions_dir", return_value=no_sessions)
        patcher.start()
        self.addCleanup(patcher.stop)
        server._session_state_cache.update(key=None, at=0.0)

    def timeline(self, outcomes):
        return server.compute_dashboard_data([], outcomes)["timeline"]

    def tokens_now(self, outcomes):
        return self.timeline(outcomes)["session_trajectories"]["s1"][-1]["tokens"]

    def reading(self, ago, tokens, session="s1", **extra):
        return {"ts": time.time() - ago, "session_id": session, "tokens": tokens, **extra}

    def compacted_then_quiet(self):
        return [
            self.reading(6400, 152000),
            self.reading(6360, 152000, compacted=True, decision="sent", post_tokens=26000),
            self.reading(6300, 0),
        ]

    def test_compacted_session_shows_post_compaction_tokens(self):
        assert self.tokens_now(self.compacted_then_quiet()) == 26000

    def test_later_real_reading_wins_over_post_compaction_tokens(self):
        outcomes = self.compacted_then_quiet() + [self.reading(100, 41000)]
        assert self.tokens_now(outcomes) == 41000

    def test_session_without_compaction_shows_last_reading(self):
        outcomes = [self.reading(300, 50000), self.reading(200, 70000)]
        assert self.tokens_now(outcomes) == 70000

    def test_compaction_without_post_tokens_keeps_last_reading(self):
        outcomes = [self.reading(300, 152000, compacted=True, decision="sent")]
        assert self.tokens_now(outcomes) == 152000

    def test_zero_token_reading_keeps_session_active(self):
        outcomes = self.compacted_then_quiet() + [self.reading(60, 0)]
        assert self.timeline(outcomes)["session_status"]["s1"] == "active"

    def test_latest_compaction_wins_when_log_is_out_of_order(self):
        outcomes = [
            self.reading(500, 150000),
            self.reading(400, 150000, compacted=True, decision="sent", post_tokens=30000),
            self.reading(900, 140000, compacted=True, decision="sent", post_tokens=20000),
        ]
        assert self.tokens_now(outcomes) == 30000

    def test_marker_after_value_is_unchanged_by_the_added_point(self):
        markers = self.timeline(self.compacted_then_quiet())["compaction_markers"]
        assert [(m["before"], m["after"]) for m in markers] == [(152000, 26000)]

    def test_session_idle_without_recent_readings(self):
        assert self.timeline(self.compacted_then_quiet())["session_status"]["s1"] == "idle"


class TestSessionFileLiveness(StateDirTestCase):
    STARTED = 1_800_000_000.0

    def timeline(self, outcomes):
        return server.compute_timeline([], outcomes)

    def reading(self, ago, tokens, session):
        return {"ts": time.time() - ago, "session_id": session, "tokens": tokens}

    def write(self, pid, current, former=(), status=None):
        self.sessions_dir.mkdir(exist_ok=True)
        body = {
            "pid": pid,
            "sessionId": current,
            "startedAt": self.STARTED * 1000,
            "formerNames": [{"name": "n", "sessionId": sid} for sid in former],
        }
        if status:
            body["status"] = status
        (self.sessions_dir / f"{pid}.json").write_text(json.dumps(body))

    def status(self, outcomes, alive=(7001, 7002), command="claude", unknown=(), ps_works=True):
        table = {os.getpid(): {"started": time.time() - 60, "command": "python3"}}
        table.update({pid: {"started": self.STARTED, "command": command} for pid in alive})
        table.update({pid: {"started": self.STARTED, "command": "zsh"} for pid in unknown})
        server._session_state_cache.update(key=None, at=0.0)
        with mock.patch.object(server, "_process_table", return_value=table if ps_works else None):
            return self.timeline(outcomes)["session_status"]

    def test_a_replaced_session_of_a_live_process_is_dropped(self):
        self.write(7001, "new-session-id-1", ["old-session-id-1"])
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        assert "old-session-" not in self.status(outcomes)

    def test_a_replaced_session_of_a_dead_process_is_closed(self):
        self.write(7001, "new-session-id-1", ["old-session-id-1"])
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        assert self.status(outcomes, alive=())["old-session-"] == "closed"

    def test_a_replaced_session_is_kept_when_ps_cannot_tell(self):
        self.write(7001, "new-session-id-1", ["old-session-id-1"])
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        assert self.status(outcomes, unknown=(7001,))["old-session-"] == "active"

    def test_a_reused_pid_that_is_not_claude_drops_nothing(self):
        self.write(7001, "new-session-id-1", ["old-session-id-1"])
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        assert "old-session-" in self.status(outcomes, command="zsh")

    def test_a_busy_session_is_active_however_old_its_last_reading(self):
        self.write(7001, "busy-session-id-1", status="busy")
        outcomes = [self.reading(3 * 3600, 90000, "busy-session-id-1")]
        assert self.status(outcomes)["busy-session"] == "active"

    def test_a_busy_session_beyond_the_live_window_is_still_listed(self):
        self.write(7001, "busy-session-id-1", status="busy")
        outcomes = [self.reading(6 * 3600, 90000, "busy-session-id-1")]
        assert self.status(outcomes)["busy-session"] == "active"

    def test_an_idle_status_is_idle_at_once(self):
        self.write(7001, "idle-session-id-1", status="idle")
        outcomes = [self.reading(60, 90000, "idle-session-id-1")]
        assert self.status(outcomes)["idle-session"] == "idle"

    def test_a_shell_status_is_active_however_old_its_last_reading(self):
        self.write(7001, "work-session-id-1", status="shell")
        outcomes = [self.reading(3 * 3600, 90000, "work-session-id-1")]
        assert self.status(outcomes)["work-session"] == "active"

    def test_an_open_idle_session_is_listed_past_four_hours(self):
        self.write(7001, "idle-session-id-1", status="idle")
        outcomes = [self.reading(6 * 3600, 90000, "idle-session-id-1")]
        assert self.status(outcomes)["idle-session"] == "idle"

    def test_an_open_session_without_a_status_is_listed_past_four_hours(self):
        self.write(7001, "open-session-id-1")
        outcomes = [self.reading(6 * 3600, 90000, "open-session-id-1")]
        assert self.status(outcomes)["open-session"] == "idle"

    def test_a_busy_status_with_a_dead_process_is_closed(self):
        self.write(7001, "busy-session-id-1", status="busy")
        outcomes = [self.reading(60, 90000, "busy-session-id-1")]
        assert self.status(outcomes, alive=())["busy-session"] == "closed"

    def test_an_idle_status_is_trusted_when_closing_is_not(self):
        self.write(7001, "idle-session-id-1", status="idle")
        (self.sessions_dir / "7004.json").write_text('{"pid": 70')
        outcomes = [self.reading(60, 90000, "idle-session-id-1")]
        assert self.status(outcomes)["idle-session"] == "idle"

    def test_a_session_no_file_names_is_closed_while_another_is_live(self):
        self.write(7001, "other-session-id-1")
        outcomes = [self.reading(60, 179000, "gone-session-id-1")]
        assert self.status(outcomes)["gone-session"] == "closed"

    def test_a_closed_session_is_dropped_after_ten_minutes(self):
        self.write(7001, "other-session-id-1")
        outcomes = [self.reading(700, 179000, "gone-session-id-1")]
        assert "gone-session" not in self.status(outcomes)

    def test_the_last_session_closed_is_closed(self):
        outcomes = [self.reading(60, 179000, "gone-session-id-1")]
        self.sessions_dir.mkdir()
        assert self.status(outcomes, alive=())["gone-session"] == "closed"

    def test_a_crashed_session_with_a_stale_file_is_closed(self):
        self.write(7001, "other-session-id-1")
        self.write(7003, "dead-session-id-1")
        outcomes = [self.reading(60, 179000, "dead-session-id-1")]
        assert self.status(outcomes, alive=(7001,))["dead-session"] == "closed"

    def test_a_stale_file_whose_pid_now_belongs_to_a_later_process_is_closed(self):
        self.write(7001, "reused-session-1")
        outcomes = [self.reading(60, 179000, "reused-session-1")]

        later = {
            os.getpid(): {"started": time.time(), "command": "python3"},
            7001: {"started": self.STARTED + 600, "command": "claude"},
        }
        with mock.patch.object(server, "_process_table", return_value=later):
            assert self.timeline(outcomes)["session_status"]["reused-sessi"] == "closed"

    def test_nothing_is_closed_when_ps_does_not_work(self):
        self.write(7001, "other-session-id-1")
        outcomes = [self.reading(60, 179000, "gone-session-id-1")]
        assert self.status(outcomes, ps_works=False)["gone-session"] == "active"

    def test_a_session_whose_process_check_failed_is_not_closed(self):
        self.write(7001, "other-session-id-1")
        self.write(7003, "slow-session-id-1")
        outcomes = [self.reading(60, 90000, "slow-session-id-1")]
        assert self.status(outcomes, unknown=(7003,))["slow-session"] == "active"

    def test_a_file_without_a_pid_keeps_its_session_open(self):
        self.sessions_dir.mkdir()
        (self.sessions_dir / "7005.json").write_text('{"sessionId": "half-session-id-1"}')
        outcomes = [self.reading(60, 90000, "half-session-id-1")]
        assert self.status(outcomes)["half-session"] == "active"

    def test_an_unreadable_session_file_closes_nothing(self):
        self.write(7001, "other-session-id-1")
        (self.sessions_dir / "7004.json").write_text('{"pid": 70')
        outcomes = [self.reading(60, 179000, "gone-session-id-1")]
        assert self.status(outcomes)["gone-session"] == "active"

    def test_a_live_session_keeps_its_age_rule(self):
        self.write(7001, "open-session-id-1")
        outcomes = [self.reading(3600, 90000, "open-session-id-1")]
        assert self.status(outcomes)["open-session"] == "idle"

    def test_a_missing_folder_changes_nothing(self):
        outcomes = [self.reading(3 * 3600, 90000, "plain-session-id-1")]
        assert self.status(outcomes)["plain-sessio"] == "idle"

    def test_a_bad_file_changes_nothing(self):
        self.sessions_dir.mkdir()
        (self.sessions_dir / "1.json").write_text("{nope")
        outcomes = [self.reading(60, 90000, "plain-session-id-1")]
        assert self.status(outcomes)["plain-sessio"] == "active"

    def ended_file(self):
        return self.state_dir / "ended-sessions.json"

    def test_an_ended_id_stays_dropped_after_the_replacing_process_exits(self):
        self.write(7001, "new-session-id-1", ["old-session-id-1"])
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        assert "old-session-" not in self.status(outcomes)
        assert list(json.loads(self.ended_file().read_text())) == ["old-session-id-1"]
        assert "old-session-" not in self.status(outcomes, alive=())

    def test_a_saved_id_older_than_a_day_is_shown_again(self):
        self.ended_file().write_text(json.dumps({"old-session-id-1": int(time.time()) - 25 * 3600}))
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        assert self.status(outcomes, alive=())["old-session-"] == "active"

    def test_an_id_that_is_current_again_is_forgotten(self):
        self.ended_file().write_text(json.dumps({"old-session-id-1": int(time.time())}))
        self.write(7001, "old-session-id-1")
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        assert self.status(outcomes)["old-session-"] == "active"
        assert json.loads(self.ended_file().read_text()) == {}

    def test_a_bad_saved_file_changes_nothing(self):
        self.ended_file().write_text("{nope")
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        assert self.status(outcomes, alive=())["old-session-"] == "active"

    def test_no_file_is_written_when_nothing_ended(self):
        outcomes = [self.reading(60, 90000, "old-session-id-1")]
        self.status(outcomes, alive=())
        assert not self.ended_file().exists()

    def ps_answer(self, code, stdout):
        done = subprocess.CompletedProcess([], code, stdout=stdout, stderr="")
        with mock.patch.object(server.subprocess, "run", return_value=done):
            return server._process_table()

    def own_line(self):
        return f"{os.getpid()} 00:10 /usr/bin/python3\n"

    def test_the_table_needs_a_clean_exit(self):
        assert self.ps_answer(0, self.own_line()) is not None
        assert self.ps_answer(1, self.own_line()) is None

    def test_a_table_without_this_server_proves_nothing(self):
        assert self.ps_answer(0, "7001 00:10 claude\n") is None

    def test_a_header_is_skipped_and_spaces_stay_in_the_command(self):
        lines = "PID ELAPSED COMMAND\n" + self.own_line() + "7001 1-00:00:10 /a b/claude\n"
        table = self.ps_answer(0, lines)
        assert table[7001]["command"] == "claude"
        assert abs(time.time() - 86410 - table[7001]["started"]) < 5

    def test_an_unreadable_pid_line_spoils_the_table(self):
        assert self.ps_answer(0, self.own_line() + "7001 soon claude\n") is None
        assert self.ps_answer(0, self.own_line() + "7001 00:10\n") is None

    def test_a_pid_too_big_for_64_bits_is_skipped(self):
        huge = "99999999999999999999 soon claude\n" + "9" * 5000 + " soon claude\n"
        assert self.ps_answer(0, self.own_line() + huge) is not None

    def test_a_carriage_return_ends_a_line(self):
        lines = f"{os.getpid()} 00:10 py\r\n7001 00:10 x\r7002 00:10 y"
        table = server._parse_process_table(lines, 0)
        assert table[7001]["command"] == "x" and table[7002]["command"] == "y"

    def test_a_start_too_big_for_a_float_means_another_process(self):
        self.write(7001, "other-session-id-1")
        body = {"pid": 7002, "sessionId": "huge-session-id-1", "startedAt": 10**400}
        (self.sessions_dir / "7002.json").write_text(json.dumps(body))
        outcomes = [self.reading(60, 90000, "huge-session-id-1")]
        assert self.status(outcomes)["huge-session"] == "closed"

    def test_the_last_line_for_a_pid_wins(self):
        table = self.ps_answer(0, self.own_line() + "7001 00:10 zsh\n7001\t00:20  claude\n")
        assert table[7001]["command"] == "claude"

    def test_etime_must_be_plain_digits(self):
        assert server._elapsed_seconds("1-00:00:10") == 86410
        for bad in ("-01:05", "+5", "1_0", "x"):
            with self.assertRaises(ValueError):
                server._elapsed_seconds(bad)

    def test_process_listing_lists_this_process(self):
        # ps on Unix, PowerShell on Windows; either way the server's own pid is listed.
        assert server._process_table() is not None

    def test_windows_table_parses_powershell_lines(self):
        lines = f"{os.getpid()} 10.5 python.exe\n7001 65.0 claude.exe\n7002 5.0 node.exe"
        table = server._parse_windows_table(lines, 1000.0)
        assert table[7001]["command"] == "claude"
        assert table[7002]["command"] == "node"
        assert table[7001]["started"] == 935.0
        assert server._parse_windows_table("7001 soon claude.exe", 0) is None
        assert server._parse_windows_table("7001 -1 claude.exe", 0) is None
        assert server._parse_windows_table("7001 10.0", 0) is None

    def test_ps_failures_mean_no_table(self):
        for error in (subprocess.TimeoutExpired(["ps"], 5), ValueError("x"), FileNotFoundError()):
            with mock.patch.object(server.subprocess, "run", side_effect=error):
                assert server._process_table() is None

    def test_ps_runs_once_with_a_timeout_and_replacement_decoding(self):
        done = subprocess.CompletedProcess([], 0, stdout=self.own_line(), stderr="")
        with mock.patch.object(server.subprocess, "run", return_value=done) as run:
            server._process_table()
        if os.name == "nt":
            assert run.call_args.args[0][0] == "powershell"
        else:
            assert run.call_args.args[0] == ["ps", "-A", "-o", "pid=,etime=,comm="]
        assert run.call_args.kwargs["timeout"] == 10
        assert run.call_args.kwargs["errors"] == "replace"

    def test_the_process_table_is_taken_after_the_files_are_read(self):
        self.write(7001, "open-session-id-1")
        order = []
        read = server._session_files

        def files(directory):
            order.append("files")
            return read(directory)

        def table():
            order.append("table")
            return None

        with mock.patch.object(server, "_session_files", side_effect=files):
            with mock.patch.object(server, "_process_table", side_effect=table):
                server._refresh_session_state(str(self.sessions_dir), time.time())
        assert order == ["files", "table"]

    def test_many_session_files_take_one_ps_run(self):
        for pid in range(7001, 7101):
            self.write(pid, f"many-session-{pid}")
        done = subprocess.CompletedProcess([], 0, stdout=self.own_line(), stderr="")
        with mock.patch.object(server.subprocess, "run", return_value=done) as run:
            server._refresh_session_state(str(self.sessions_dir), time.time())
        assert run.call_count == 1

    def test_a_refresh_holds_the_lock(self):
        seen = []

        def refresh(directory, now):
            seen.append(server._session_state_lock.locked())
            return (frozenset(), frozenset(), frozenset(), None)

        server._session_state_cache.update(key=None, at=0.0)
        with mock.patch.object(server, "_refresh_session_state", side_effect=refresh):
            server._session_state()
        assert seen == [True]

    def test_a_second_caller_gets_the_last_value_while_a_refresh_runs(self):
        last = (frozenset({"old"}), frozenset(), frozenset(), None)
        started, release = threading.Event(), threading.Event()

        def slow_refresh(directory, now):
            started.set()
            release.wait(10)
            return (frozenset(), frozenset(), frozenset(), None)

        server._session_state_cache.update(key=server._sessions_dir(), at=0.0, value=last)
        with mock.patch.object(server, "_refresh_session_state", side_effect=slow_refresh):
            first = threading.Thread(target=server._session_state)
            first.start()
            assert started.wait(10)
            begun = time.monotonic()
            assert server._session_state() == last
            assert time.monotonic() - begun < 1
            release.set()
            first.join(10)

    def test_the_folder_is_read_once_inside_the_cache_window(self):
        self.write(7001, "busy-session-id-1", status="busy")
        outcomes = [self.reading(3 * 3600, 90000, "busy-session-id-1")]
        self.status(outcomes)
        (self.sessions_dir / "7001.json").unlink()
        with mock.patch.object(server, "_process_table", return_value=None):
            assert self.timeline(outcomes)["session_status"]["busy-session"] == "active"


class TestTranscriptCompactions(StateDirTestCase):
    """Compaction markers come from each charted session's transcript when it exists."""

    SESSION = "1c487300-2099-4b15-a85b-ce4a320b933a"

    def setUp(self):
        super().setUp()
        self.projects = self.state_dir / "projects"
        (self.projects / "-Users-me").mkdir(parents=True)
        patcher = mock.patch.object(server, "PROJECTS_DIR", self.projects)
        patcher.start()
        self.addCleanup(patcher.stop)
        server._transcripts.clear()
        self.addCleanup(server._transcripts.clear)
        self.now = time.time()

    def iso(self, ago):
        return datetime.fromtimestamp(self.now - ago, tz=timezone.utc).isoformat()

    def boundary(self, ago, trigger, pre, post, ms=40000):
        return {
            "type": "system",
            "subtype": "compact_boundary",
            "timestamp": self.iso(ago),
            "compactMetadata": {
                "trigger": trigger,
                "preTokens": pre,
                "postTokens": post,
                "durationMs": ms,
            },
        }

    def write_transcript(self, rows, mode="w"):
        path = self.projects / "-Users-me" / f"{self.SESSION}.jsonl"
        with open(path, mode) as f:
            for row in rows:
                f.write(json.dumps(row) + "\n")

    def outcomes(self, *extra):
        readings = [
            {"ts": self.now - 900, "session_id": self.SESSION, "tokens": 200000},
            {"ts": self.now - 60, "session_id": self.SESSION, "tokens": 50000},
        ]
        return readings + list(extra)

    def markers(self, outcomes):
        return server.live_dashboard_data([], outcomes)["timeline"]["compaction_markers"]

    def test_exact_before_after_and_duration_come_from_the_transcript(self):
        self.write_transcript(
            [{"type": "user", "message": "hi"}, self.boundary(400, "auto", 217477, 37939, 374152)]
        )
        [marker] = self.markers(self.outcomes())
        assert (marker["before"], marker["after"], marker["by"], marker["seconds"]) == (
            217477,
            37939,
            "auto",
            374,
        )

    def test_manual_compaction_near_a_ctx_guard_send_is_credited_to_ctx_guard(self):
        self.write_transcript([self.boundary(600, "manual", 160000, 34000)])
        sent = {
            "ts": self.now - 560,
            "session_id": self.SESSION,
            "tokens": 160000,
            "compacted": True,
            "decision": "sent",
        }
        [marker] = self.markers(self.outcomes(sent))
        assert marker["by"] == "ctx-guard"

    def test_manual_compaction_without_a_send_is_the_user(self):
        self.write_transcript([self.boundary(600, "manual", 160000, 34000)])
        assert self.markers(self.outcomes())[0]["by"] == "manual"

    def test_appended_compactions_are_picked_up(self):
        self.write_transcript([self.boundary(600, "auto", 217000, 30000)])
        assert len(self.markers(self.outcomes())) == 1
        self.write_transcript([self.boundary(300, "auto", 218000, 31000)], mode="a")
        assert [m["before"] for m in self.markers(self.outcomes())] == [217000, 218000]

    def test_compactions_before_the_first_reading_are_left_out(self):
        self.write_transcript([self.boundary(5000, "auto", 217000, 30000)])
        assert self.markers(self.outcomes()) == []

    def test_logged_markers_stay_when_there_is_no_transcript(self):
        sent = {
            "ts": self.now - 500,
            "session_id": self.SESSION,
            "tokens": 160000,
            "compacted": True,
            "decision": "sent",
            "post_tokens": 30000,
        }
        [marker] = self.markers(self.outcomes(sent))
        assert (marker["before"], marker["after"]) == (160000, 30000)

    def test_marker_sits_where_the_compaction_started(self):
        self.write_transcript([self.boundary(400, "auto", 217000, 30000, 100000)])
        [marker] = self.markers(self.outcomes())
        assert abs(marker["ts"] - (self.now - 500)) < 1

    def test_json_line_that_is_not_an_object_is_skipped(self):
        path = self.projects / "-Users-me" / f"{self.SESSION}.jsonl"
        path.write_text('["compact_boundary"]\n"compact_boundary"\n')
        self.write_transcript([self.boundary(400, "auto", 217000, 30000)], mode="a")
        assert [m["before"] for m in self.markers(self.outcomes())] == [217000]

    def test_logged_ctx_guard_compaction_stays_until_the_transcript_has_it(self):
        self.write_transcript([{"type": "user", "message": "hi"}])
        sent = {
            "ts": self.now - 500,
            "session_id": self.SESSION,
            "tokens": 160000,
            "compacted": True,
            "decision": "sent",
        }
        [marker] = self.markers(self.outcomes(sent))
        assert (marker["before"], marker["by"]) == (160000, "ctx-guard")

    def test_session_id_with_a_trailing_newline_is_refused(self):
        assert server.transcript_compactions(self.SESSION + "\n") is None

    def test_session_id_that_is_not_a_uuid_never_reaches_the_file_system(self):
        assert server.transcript_compactions("../../etc/passwd") is None

    def compaction_stats(self, outcomes):
        return server.live_dashboard_data([], outcomes)["stats"]["compaction"]

    def test_stats_count_every_compaction_in_the_transcript(self):
        self.write_transcript(
            [self.boundary(800, "auto", 217000, 30000), self.boundary(300, "manual", 120000, 20000)]
        )
        stats = self.compaction_stats(self.outcomes())
        assert stats["total_compacted"] == 2
        assert stats["total_savings"] == 187000 + 100000
        assert stats["max_savings"] == 187000
        assert stats["avg_savings"] == round((187000 + 100000) / 2)

    def test_stats_ignore_a_logged_drop_the_transcript_does_not_have(self):
        self.write_transcript([{"type": "user", "message": "hi"}])
        assert self.compaction_stats(self.outcomes())["total_compacted"] == 0

    def test_stats_fall_back_to_the_log_without_a_transcript(self):
        sent = {
            "ts": self.now - 500,
            "session_id": self.SESSION,
            "tokens": 160000,
            "compacted": True,
            "decision": "sent",
            "post_tokens": 30000,
        }
        stats = self.compaction_stats(self.outcomes(sent))
        assert (stats["total_compacted"], stats["total_savings"]) == (1, 130000)

    def test_internal_keys_stay_out_of_the_api(self):
        data = server.live_dashboard_data([], self.outcomes())
        assert set(data) == {"stats", "timeline"}


class TestAboutEndpoint(unittest.TestCase):
    """GET /api/about: install and release facts for the About tab."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        state_dir = Path(self._tmp.name).resolve()
        version_file = state_dir / "scripts" / "VERSION"
        version_file.parent.mkdir(parents=True)
        for name, value in {
            "STATE_DIR": state_dir,
            "LOG_FILE": state_dir / "log.jsonl",
            "OUTCOMES_FILE": state_dir / "session-outcomes.jsonl",
            "VERSION_FILE": version_file,
        }.items():
            patcher = mock.patch.object(server, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.state_dir = state_dir
        self.version_file = version_file
        self.server = server.QuietHTTPServer(("127.0.0.1", 0), server.DashboardHandler)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)

    def _get_about(self):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=5)
        conn.request("GET", "/api/about")
        resp = conn.getresponse()
        body = resp.read()
        conn.close()
        return resp.status, json.loads(body)

    def test_about_reports_version_and_install_dates(self):
        self.version_file.write_text("v1.2.3\n")
        now = time.time()
        (self.state_dir / "log.jsonl").write_text(
            json.dumps({"ts": now - 100, "hook": "idle-compact", "result": "sent"}) + "\n"
        )
        status, data = self._get_about()
        assert status == 200
        assert data["version"] == "v1.2.3"
        assert data["release_url"].endswith("/releases/tag/v1.2.3")
        assert data["repository"] == server.REPO_URL
        assert abs(data["installed_at"] - (now - 100)) < 1
        assert abs(data["last_updated"] - self.version_file.stat().st_mtime) < 1
        assert data["state_dir"] == str(self.state_dir)
        assert data["server"]["uptime_seconds"] >= 0
        assert data["generated_at"] >= now

    def test_skips_malformed_first_log_line(self):
        now = time.time()
        (self.state_dir / "log.jsonl").write_text(
            "not json at all\n"
            + "\n"
            + json.dumps({"ts": now - 50, "hook": "idle-compact", "result": "sent"})
            + "\n"
        )
        _, data = self._get_about()
        assert abs(data["installed_at"] - (now - 50)) < 1

    def test_falls_back_to_state_dir_when_no_log(self):
        _, data = self._get_about()
        assert data["version"] is None
        assert "release_url" not in data
        assert abs(data["installed_at"] - self.state_dir.stat().st_mtime) < 1

    def test_non_numeric_ts_counts_as_no_log(self):
        (self.state_dir / "log.jsonl").write_text(
            json.dumps({"ts": "yesterday", "hook": "idle-compact"}) + "\n"
        )
        _, data = self._get_about()
        assert abs(data["installed_at"] - self.state_dir.stat().st_mtime) < 1

    def test_about_is_an_allowed_path(self):
        assert "/api/about" in server.DashboardHandler.ALLOWED_PATHS


class TestPortRecovery(unittest.TestCase):
    """Port-conflict recovery: identity probe, termination, PID file, reclaim flow."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        pid_file = Path(self._tmp.name) / "dashboard.pid"
        patcher = mock.patch.object(server, "PID_FILE", pid_file)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.pid_file = pid_file

    def test_probe_dashboard_true_for_our_server(self):
        httpd = server.QuietHTTPServer(("127.0.0.1", 0), server.DashboardHandler)
        port = httpd.server_address[1]
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        self.addCleanup(httpd.server_close)
        self.addCleanup(httpd.shutdown)
        assert server.probe_dashboard(port) is True

    def test_probe_dashboard_false_for_foreign_server(self):
        class ForeignHandler(server.BaseHTTPRequestHandler):
            def do_GET(self):
                body = b'{"status": "ok", "server": "something-else"}'
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        httpd = server.QuietHTTPServer(("127.0.0.1", 0), ForeignHandler)
        port = httpd.server_address[1]
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        self.addCleanup(httpd.server_close)
        self.addCleanup(httpd.shutdown)
        assert server.probe_dashboard(port) is False

    def test_probe_dashboard_false_when_nothing_listens(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        assert server.probe_dashboard(port) is False

    def test_terminate_pid_signels_and_detects_death(self):
        pid = os.fork()
        if pid == 0:
            time.sleep(30)
            os._exit(0)
        try:
            assert server._terminate_pid(pid) is True
        finally:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
            try:
                os.waitpid(pid, 0)
            except ChildProcessError:
                pass  # already reaped by _terminate_pid

    def test_recover_port_kills_stale_server_and_frees_port(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]

        pid = os.fork()
        if pid == 0:
            holder = socket.socket()
            holder.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            holder.bind(("127.0.0.1", port))
            holder.listen(1)
            time.sleep(30)
            os._exit(0)

        deadline = time.time() + 5
        while time.time() < deadline:
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                    break
            except OSError:
                time.sleep(0.1)

        self.pid_file.write_text(str(pid))
        with (
            mock.patch.object(server, "_port_owner_pid", return_value=pid),
            mock.patch.object(server, "probe_dashboard", return_value=False),
        ):
            assert server.recover_port(port) is True

        httpd = server.QuietHTTPServer(("127.0.0.1", port), server.DashboardHandler)
        httpd.server_close()
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass
        try:
            os.waitpid(pid, 0)
        except ChildProcessError:
            pass  # already reaped by recover_port

    def test_pid_file_roundtrip(self):
        server._write_pid_file(4242)
        assert server._read_pid_file() == 4242

    def test_remove_pid_file_leaves_other_pid(self):
        self.pid_file.write_text("9999")
        server._remove_pid_file(1234)
        assert self.pid_file.read_text() == "9999"
        server._write_pid_file(1234)
        server._remove_pid_file(1234)
        assert not self.pid_file.exists()


def recall_row(event, **fields):
    return {"ts": 1797000000.1, "hook": "recall", "event": event, **fields}


class TestRecallStats(StateDirTestCase):
    def recall(self, entries):
        return server.compute_stats(entries, [])["recall"]

    def test_empty_log_gives_zeros_and_null_hit_rate(self):
        assert self.recall([]) == {
            "index_runs": 0,
            "chunks_indexed": 0,
            "injections": 0,
            "misses": 0,
            "errors": 0,
            "hit_rate": None,
            "chars_injected": 0,
            "est_tokens_injected": 0,
            "sessions_with_recall": 0,
        }

    def test_other_hooks_do_not_count(self):
        entries = [{"ts": 1.0, "hook": "idle-compact", "event": "recall_inject", "chars": 40}]
        assert self.recall(entries)["injections"] == 0

    def test_mixed_rows_are_summed(self):
        entries = [
            recall_row("recall_index", session_id="a", compacts=1, chunks=42, spills=3),
            recall_row("recall_index", session_id="b", chunks=8),
            recall_row("recall_inject", session_id="a", snippets=2, chars=5120, top_score=3.2),
            recall_row("recall_inject", session_id="a", chars=1000),
            recall_row("recall_inject", session_id="b", chars=3),
            recall_row("recall_miss", session_id="a"),
            recall_row("recall_error", session_id="a", stage="index"),
        ]
        assert self.recall(entries) == {
            "index_runs": 2,
            "chunks_indexed": 50,
            "injections": 3,
            "misses": 1,
            "errors": 1,
            "hit_rate": 75.0,
            "chars_injected": 6123,
            "est_tokens_injected": 1531,
            "sessions_with_recall": 2,
        }

    def test_bad_fields_and_rows_are_skipped(self):
        entries = [
            recall_row("recall_index", chunks="many"),
            recall_row("recall_index", chunks=True),
            recall_row("recall_inject", session_id=7, chars=2.5),
            recall_row("recall_inject", session_id="", chars=-4),
            recall_row("recall_inject", chars=10**30),
            recall_row(5),
            recall_row("recall_other"),
            {"ts": 1.0, "hook": "recall"},
        ]
        recall = self.recall(entries)
        assert recall["index_runs"] == 2
        assert recall["chunks_indexed"] == 0
        assert recall["injections"] == 3
        assert recall["chars_injected"] == 0
        assert recall["sessions_with_recall"] == 0

    def test_hit_rate_is_null_without_inject_or_miss_rows(self):
        assert self.recall([recall_row("recall_index", chunks=3)])["hit_rate"] is None

    def test_error_rows_are_counted_and_ignore_other_fields(self):
        entries = [
            recall_row("recall_error", session_id="a"),
            recall_row("recall_error"),
            recall_row("recall_error", stage=5),
        ]
        assert self.recall(entries)["errors"] == 3

    def test_hit_rate_is_zero_with_only_misses(self):
        assert self.recall([recall_row("recall_miss")])["hit_rate"] == 0.0

    def test_window_drops_old_recall_rows(self):
        now = time.time()
        self.write_jsonl(
            "log.jsonl",
            [
                {**recall_row("recall_inject", session_id="a", chars=400), "ts": now - 5 * 86400},
                {**recall_row("recall_inject", session_id="b", chars=800), "ts": now - 60},
            ],
        )
        assert server.compute_stats(*server.load_window(1))["recall"]["chars_injected"] == 800
        assert server.compute_stats(*server.load_window(0))["recall"]["chars_injected"] == 1200
