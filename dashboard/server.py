#!/usr/bin/env python3
"""Lightweight HTTP server serving the ctx-guard dashboard and JSON API.

Usage:
    python3 dashboard/server.py              # serves on http://localhost:8765
    python3 dashboard/server.py --port 9000  # custom port

Endpoints:
    GET /                → dashboard HTML (inline, no external deps except Chart.js CDN)
    GET /api/stats       → aggregated statistics as JSON
    GET /api/timeline    → per-event timeline data for charts
"""
import argparse
import json
import os
import sys
from http.server import HTTPServer, SimpleHTTPRequestHandler
from pathlib import Path
from datetime import datetime, timezone

STATE_DIR = Path.home() / ".claude" / "context-guard"
LOG_FILE = STATE_DIR / "log.jsonl"
OUTCOMES_FILE = STATE_DIR / "session-outcomes.jsonl"
DASHBOARD_HTML = Path(__file__).parent / "index.html"


def read_jsonl(path: Path) -> list[dict]:
    """Read a JSONL file, skipping malformed lines."""
    records = []
    if not path.exists():
        return records
    with open(path) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                records.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    return records


def compute_stats(log_entries: list[dict], outcomes: list[dict]) -> dict:
    """Compute aggregate statistics from log and outcome records."""
    # Hook invocation counts and latencies
    hook_stats: dict[str, dict] = {}
    for entry in log_entries:
        hook = entry.get("hook", "unknown")
        result = entry.get("result", "unknown")
        if hook not in hook_stats:
            hook_stats[hook] = {"total": 0, "results": {}, "errors": 0}
        hook_stats[hook]["total"] += 1
        hook_stats[hook]["results"][result] = hook_stats[hook]["results"].get(result, 0) + 1
        if result in ("error", "worker-error", "worker-error-after-send"):
            hook_stats[hook]["errors"] += 1

    # Session outcome stats
    total_outcomes = len(outcomes)
    compacted_count = sum(1 for o in outcomes if o.get("compacted"))
    total_savings = 0
    savings_list = []
    for o in outcomes:
        pre = o.get("tokens", 0)
        post = o.get("post_tokens")
        if pre and post and pre > post:
            saved = pre - post
            total_savings += saved
            savings_list.append(saved)

    avg_savings = total_savings / len(savings_list) if savings_list else 0
    max_savings = max(savings_list) if savings_list else 0

    # Token history from outcomes
    token_values = [o.get("tokens", 0) for o in outcomes if o.get("tokens", 0) > 0]
    avg_tokens = sum(token_values) / len(token_values) if token_values else 0
    max_tokens = max(token_values) if token_values else 0

    # Idle-compact specific stats
    idle_entries = [e for e in log_entries if e.get("hook") == "idle-compact"]
    idle_sent = sum(1 for e in idle_entries if e.get("result") == "sent")
    idle_confirmed = sum(1 for e in idle_entries if e.get("result") == "compact-confirmed")
    idle_skipped = sum(1 for e in idle_entries if e.get("result", "").startswith("skipped"))

    return {
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "log_entries": len(log_entries),
        "session_outcomes": total_outcomes,
        "hooks": hook_stats,
        "tokens": {
            "avg": round(avg_tokens),
            "max": max_tokens,
            "data_points": len(token_values),
        },
        "compaction": {
            "total_compacted": compacted_count,
            "total_savings": total_savings,
            "avg_savings": round(avg_savings),
            "max_savings": max_savings,
            "savings_data_points": len(savings_list),
        },
        "idle_compact": {
            "total_invocations": len(idle_entries),
            "sent": idle_sent,
            "confirmed": idle_confirmed,
            "skipped": idle_skipped,
            "confirmation_rate": round(idle_confirmed / idle_sent * 100, 1) if idle_sent else 0,
        },
    }


def compute_timeline(log_entries: list[dict], outcomes: list[dict]) -> dict:
    """Compute time-series data for charts."""
    # Token timeline from outcomes
    token_timeline = []
    for o in outcomes:
        ts = o.get("ts")
        tokens = o.get("tokens", 0)
        if ts and tokens > 0:
            token_timeline.append({
                "ts": ts,
                "tokens": tokens,
                "compacted": o.get("compacted", False),
                "post_tokens": o.get("post_tokens"),
            })
    token_timeline.sort(key=lambda x: x["ts"])

    # Compaction events
    compact_events = []
    for o in outcomes:
        if o.get("compacted") and o.get("tokens") and o.get("post_tokens"):
            compact_events.append({
                "ts": o.get("ts"),
                "pre": o["tokens"],
                "post": o["post_tokens"],
                "saved": o["tokens"] - o["post_tokens"],
            })
    compact_events.sort(key=lambda x: x["ts"])

    # Hook activity over time — bucketed by both hour and minute
    hourly_activity: dict[str, dict[str, int]] = {}
    minute_activity: dict[str, dict[str, int]] = {}
    for entry in log_entries:
        ts = entry.get("ts")
        hook = entry.get("hook", "unknown")
        if not ts:
            continue
        dt = datetime.fromtimestamp(ts, tz=timezone.utc)
        hour_key = dt.strftime("%Y-%m-%d %H:00")
        minute_key = dt.strftime("%Y-%m-%d %H:%M")
        if hour_key not in hourly_activity:
            hourly_activity[hour_key] = {}
        hourly_activity[hour_key][hook] = hourly_activity[hour_key].get(hook, 0) + 1
        if minute_key not in minute_activity:
            minute_activity[minute_key] = {}
        minute_activity[minute_key][hook] = minute_activity[minute_key].get(hook, 0) + 1

    return {
        "token_timeline": token_timeline,
        "compact_events": compact_events,
        "hourly_activity": hourly_activity,
        "minute_activity": minute_activity,
    }


class DashboardHandler(SimpleHTTPRequestHandler):
    """Custom handler serving the dashboard and API endpoints."""

    def do_GET(self):
        if self.path == "/" or self.path == "/index.html":
            self._serve_dashboard()
        elif self.path == "/api/stats":
            self._serve_json(compute_stats(read_jsonl(LOG_FILE), read_jsonl(OUTCOMES_FILE)))
        elif self.path == "/api/timeline":
            self._serve_json(compute_timeline(read_jsonl(LOG_FILE), read_jsonl(OUTCOMES_FILE)))
        elif self.path == "/api/live":
            self._serve_sse()
        else:
            super().do_GET()

    def _serve_sse(self):
        """Stream live updates via Server-Sent Events every 5 seconds."""
        import time
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Connection", "keep-alive")
        self.end_headers()
        try:
            while True:
                stats = compute_stats(read_jsonl(LOG_FILE), read_jsonl(OUTCOMES_FILE))
                timeline = compute_timeline(read_jsonl(LOG_FILE), read_jsonl(OUTCOMES_FILE))
                payload = json.dumps({"stats": stats, "timeline": timeline})
                self.wfile.write(f"data: {payload}\n\n".encode())
                self.wfile.flush()
                time.sleep(5)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def _serve_dashboard(self):
        if not DASHBOARD_HTML.exists():
            self.send_error(404, "Dashboard HTML not found")
            return
        content = DASHBOARD_HTML.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def _serve_json(self, data: dict):
        content = json.dumps(data, indent=2).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, format, *args):
        """Suppress default logging to keep output clean."""
        pass


def main():
    parser = argparse.ArgumentParser(description="ctx-guard dashboard server")
    parser.add_argument("--port", type=int, default=8765, help="Port to serve on (default: 8765)")
    args = parser.parse_args()

    server = HTTPServer(("127.0.0.1", args.port), DashboardHandler)
    server.allow_reuse_address = True
    print(f"📊 ctx-guard dashboard running at http://localhost:{args.port}")
    print(f"   Reading from: {STATE_DIR}")
    print(f"   Press Ctrl+C to stop")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nShutting down.")
        server.server_close()


if __name__ == "__main__":
    main()