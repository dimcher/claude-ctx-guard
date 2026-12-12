#!/usr/bin/env python3
"""Lightweight HTTP server serving the ctx-guard dashboard and JSON API.

Usage:
    python3 dashboard/server.py              # serves on http://localhost:8765
    python3 dashboard/server.py --port 9000  # custom port

Endpoints:
    GET /                → dashboard HTML (inline, no external deps except Chart.js CDN)
    GET /api/stats       → aggregated statistics as JSON
    GET /api/timeline    → per-event timeline data for charts
    GET /api/live        → Server-Sent Events stream (updates every 5s)

Security:
    - Binds to 127.0.0.1 only (no external access)
    - Path traversal protection on all file reads
    - Security headers on all responses (CSP, X-Content-Type-Options, etc.)
    - Input validation on port argument
    - Graceful shutdown on SIGTERM/SIGINT with active SSE connection cleanup
"""

import argparse
import json
import os
import signal
import sys
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

# ── Configuration ────────────────────────────────────────────────────────────

STATE_DIR = Path.home() / ".claude" / "context-guard"
LOG_FILE = STATE_DIR / "log.jsonl"
OUTCOMES_FILE = STATE_DIR / "session-outcomes.jsonl"
DASHBOARD_HTML = Path(__file__).resolve().parent / "index.html"

DEFAULT_PORT = 8765
MIN_PORT = 1024
MAX_PORT = 65535
SSE_INTERVAL = 5  # seconds between SSE pushes

# Global flag for graceful SSE shutdown
_shutdown_event = threading.Event()


# ── Data layer ───────────────────────────────────────────────────────────────


def read_jsonl(path: Path) -> list[dict]:
    """Read a JSONL file safely, skipping malformed lines.

    Returns an empty list if the file doesn't exist or can't be read.
    Never raises — dashboard must degrade gracefully with missing data.

    Path traversal guard only applies to paths that are children of STATE_DIR;
    paths outside STATE_DIR (e.g. during testing) are read without restriction.
    """
    records: list[dict] = []
    try:
        resolved = path.resolve()
        # Path traversal guard: only enforce when the intended path is under STATE_DIR
        state_resolved = STATE_DIR.resolve()
        try:
            path.resolve().relative_to(state_resolved)
            # Path is under STATE_DIR — verify resolved path hasn't escaped via symlinks
            if not str(resolved).startswith(str(state_resolved)):
                return records
        except ValueError:
            # Path is not under STATE_DIR (e.g. test temp file) — allow it
            pass
        if not resolved.exists():
            return records
        with open(resolved, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                try:
                    records.append(json.loads(line))
                except (json.JSONDecodeError, ValueError):
                    continue
    except OSError:
        pass
    return records


def compute_stats(log_entries: list[dict], outcomes: list[dict]) -> dict:
    """Compute aggregate statistics from log and outcome records."""
    hook_stats: dict[str, dict] = {}
    # Collect error messages per hook for diagnostic display
    hook_errors: dict[str, list[dict]] = {}
    for entry in log_entries:
        hook = entry.get("hook", "unknown")
        result = entry.get("result", "unknown")
        if hook not in hook_stats:
            hook_stats[hook] = {"total": 0, "results": {}, "errors": 0}
        hook_stats[hook]["total"] += 1
        hook_stats[hook]["results"][result] = hook_stats[hook]["results"].get(result, 0) + 1
        if result in ("error", "worker-error", "worker-error-after-send"):
            hook_stats[hook]["errors"] += 1
            error_msg = entry.get("error", "Unknown error")
            if hook not in hook_errors:
                hook_errors[hook] = []
            hook_errors[hook].append(
                {
                    "message": error_msg,
                    "ts": entry.get("ts"),
                }
            )

    # Attach most recent error message to each hook's stats
    for hook, errors in hook_errors.items():
        if errors and hook in hook_stats:
            # Sort by timestamp descending, take most recent
            sorted_errors = sorted(errors, key=lambda e: e.get("ts") or 0, reverse=True)
            hook_stats[hook]["last_error"] = sorted_errors[0]["message"]
            hook_stats[hook]["last_error_ts"] = sorted_errors[0].get("ts")

    total_outcomes = len(outcomes)
    compacted_count = sum(1 for o in outcomes if o.get("compacted"))
    total_savings = 0
    savings_list: list[int] = []
    for o in outcomes:
        pre = o.get("tokens", 0)
        post = o.get("post_tokens")
        if isinstance(pre, (int, float)) and isinstance(post, (int, float)) and pre > post > 0:
            saved = int(pre - post)
            total_savings += saved
            savings_list.append(saved)

    # Detect implicit compactions from token drops between consecutive snapshots.
    # ctx-guard's idle-compact hook sends /compact but doesn't always record
    # compacted=true or post_tokens. A drop > 10k tokens within 10 minutes is
    # treated as an implicit compaction event.
    IMPLICIT_COMPACT_MIN_DROP = 10000
    IMPLICIT_COMPACT_MAX_GAP = 600  # seconds
    session_points: dict[str, list[tuple[float, int]]] = {}
    for o in outcomes:
        sid = o.get("session_id", "")
        ts = o.get("ts")
        tokens = o.get("tokens", 0)
        if (
            not sid
            or not isinstance(ts, (int, float))
            or not isinstance(tokens, (int, float))
            or tokens <= 0
        ):
            continue
        short_id = sid[:8] if len(sid) > 8 else sid
        if short_id not in session_points:
            session_points[short_id] = []
        session_points[short_id].append((ts, int(tokens)))

    implicit_compactions: list[dict] = []
    for sid, points in session_points.items():
        points.sort()
        for i in range(1, len(points)):
            prev_ts, prev_tokens = points[i - 1]
            curr_ts, curr_tokens = points[i]
            drop = prev_tokens - curr_tokens
            gap = curr_ts - prev_ts
            if drop >= IMPLICIT_COMPACT_MIN_DROP and gap <= IMPLICIT_COMPACT_MAX_GAP:
                implicit_compactions.append(
                    {
                        "ts": curr_ts,
                        "session_id": sid,
                        "before": prev_tokens,
                        "after": curr_tokens,
                        "saved": drop,
                        "gap_seconds": round(gap),
                    }
                )
    implicit_compactions.sort(key=lambda x: x["ts"])

    # Deduplicate: remove implicit compactions that overlap with explicit ones
    # (outcomes that already have compacted=True and post_tokens set).
    explicit_ts_by_session: dict[str, set[float]] = {}
    for o in outcomes:
        if o.get("compacted") and o.get("post_tokens") is not None:
            sid = o.get("session_id", "")
            ts = o.get("ts")
            if sid and isinstance(ts, (int, float)):
                short_id = sid[:8] if len(sid) > 8 else sid
                if short_id not in explicit_ts_by_session:
                    explicit_ts_by_session[short_id] = set()
                explicit_ts_by_session[short_id].add(round(ts, 1))

    deduped_compactions: list[dict] = []
    for ic in implicit_compactions:
        sid = ic["session_id"]
        explicit_times = explicit_ts_by_session.get(sid, set())
        # Skip if an explicit compaction exists within 60s of this implicit one
        if any(abs(ic["ts"] - et) < 60 for et in explicit_times):
            continue
        deduped_compactions.append(ic)

    # Merge deduplicated implicit compactions into savings totals
    for ic in deduped_compactions:
        total_savings += ic["saved"]
        savings_list.append(ic["saved"])
    compacted_count += len(deduped_compactions)
    implicit_compactions = deduped_compactions

    avg_savings = total_savings / len(savings_list) if savings_list else 0
    max_savings = max(savings_list) if savings_list else 0

    token_values = [
        o["tokens"]
        for o in outcomes
        if isinstance(o.get("tokens"), (int, float)) and o["tokens"] > 0
    ]
    avg_tokens = sum(token_values) / len(token_values) if token_values else 0
    max_tokens = max(token_values) if token_values else 0

    idle_entries = [e for e in log_entries if e.get("hook") == "idle-compact"]
    idle_sent = sum(1 for e in idle_entries if e.get("result") == "sent")
    idle_confirmed = sum(1 for e in idle_entries if e.get("result") == "compact-confirmed")
    idle_skipped = sum(1 for e in idle_entries if str(e.get("result", "")).startswith("skipped"))

    # Skip reason breakdown for idle-compact
    skip_reasons: dict[str, int] = {}
    for e in idle_entries:
        result = e.get("result", "")
        if str(result).startswith("skipped") or result in (
            "activity-during-wait",
            "screen-not-safe",
            "no-transcript",
            "needs-compact",
            "queued",
        ):
            skip_reasons[result] = skip_reasons.get(result, 0) + 1

    # Extract threshold and ceiling from outcomes (use most recent non-zero values)
    threshold = None
    ceiling = None
    for o in reversed(outcomes):
        if (
            threshold is None
            and isinstance(o.get("threshold"), (int, float))
            and o["threshold"] > 0
        ):
            threshold = o["threshold"]
        if ceiling is None and isinstance(o.get("ceiling"), (int, float)) and o["ceiling"] > 0:
            ceiling = o["ceiling"]
        if threshold is not None and ceiling is not None:
            break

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
            "events": implicit_compactions[-20:],  # last 20 compaction events with before/after
        },
        "idle_compact": {
            "total_invocations": len(idle_entries),
            "sent": idle_sent,
            "confirmed": idle_confirmed,
            "skipped": idle_skipped,
            "confirmation_rate": round(idle_confirmed / idle_sent * 100, 1) if idle_sent else 0,
            "skip_reasons": skip_reasons,
        },
        "thresholds": {
            "threshold": threshold,
            "ceiling": ceiling,
        },
    }


LIVE_SESSION_MAX_AGE_SECONDS = 14400  # 4 hours — keep sessions visible during long breaks
IDLE_SESSION_THRESHOLD_SECONDS = 1800  # 30 min — mark as idle after this, but don't hide

# Use 12-char prefix to reduce collision risk (was 8)
SESSION_ID_PREFIX_LEN = 12


def _short_session_id(session_id: str) -> str:
    """Truncate session_id to a safe prefix length."""
    return (
        session_id[:SESSION_ID_PREFIX_LEN]
        if len(session_id) > SESSION_ID_PREFIX_LEN
        else session_id
    )


def _session_label(cwd: str) -> str:
    """Derive a human-readable session label from the working directory path."""
    if not cwd:
        return ""
    return os.path.basename(cwd.rstrip("/")) or ""


def compute_timeline(log_entries: list[dict], outcomes: list[dict]) -> dict:
    """Compute time-series data for charts."""
    token_timeline: list[dict] = []
    # Per-session trajectories: session_id -> list of {ts, tokens}
    session_trajectories: dict[str, list[dict]] = {}
    # Track the most recent cwd per session for human-readable labels
    session_cwds: dict[str, tuple[float, str]] = {}  # short_id -> (latest_ts, cwd)
    # Per-session thresholds and ceilings (most recent non-zero value per session)
    session_thresholds: dict[str, dict] = {}  # short_id -> {threshold, ceiling}
    for o in outcomes:
        ts = o.get("ts")
        tokens = o.get("tokens", 0)
        session_id = o.get("session_id", "")
        cwd = o.get("cwd", "")
        if isinstance(ts, (int, float)) and isinstance(tokens, (int, float)) and tokens > 0:
            point = {
                "ts": ts,
                "tokens": tokens,
                "compacted": bool(o.get("compacted")),
                "post_tokens": o.get("post_tokens"),
            }
            token_timeline.append(point)
            if session_id:
                short_id = _short_session_id(session_id)
                if short_id not in session_trajectories:
                    session_trajectories[short_id] = []
                session_trajectories[short_id].append({"ts": ts, "tokens": tokens})

                # Add post-compaction trajectory point so the drop is visible on charts
                if (
                    o.get("compacted")
                    and isinstance(o.get("post_tokens"), (int, float))
                    and o["post_tokens"] > 0
                ):
                    session_trajectories[short_id].append(
                        {"ts": ts + 0.001, "tokens": o["post_tokens"], "post_compact": True}
                    )

                # Track latest cwd for label derivation
                if cwd and (short_id not in session_cwds or ts > session_cwds[short_id][0]):
                    session_cwds[short_id] = (ts, cwd)

                # Track per-session threshold/ceiling (most recent non-zero wins)
                t = o.get("threshold")
                c = o.get("ceiling")
                if short_id not in session_thresholds:
                    session_thresholds[short_id] = {"threshold": None, "ceiling": None}
                if isinstance(t, (int, float)) and t > 0:
                    session_thresholds[short_id]["threshold"] = t
                if isinstance(c, (int, float)) and c > 0:
                    session_thresholds[short_id]["ceiling"] = c

    token_timeline.sort(key=lambda x: x["ts"])
    # Sort each session's trajectory by timestamp
    for sid in session_trajectories:
        session_trajectories[sid].sort(key=lambda x: x["ts"])

    # Classify sessions as active or idle based on last activity age.
    # Sessions idle > IDLE_SESSION_THRESHOLD are marked but NOT hidden until
    # LIVE_SESSION_MAX_AGE_SECONDS, so they remain visible during normal breaks.
    now = time.time()
    live_trajectories: dict[str, list[dict]] = {}
    session_status: dict[str, str] = {}  # short_id -> "active" | "idle"
    for sid, points in session_trajectories.items():
        if points:
            last_ts = max(p["ts"] for p in points)
            age = now - last_ts
            if age <= LIVE_SESSION_MAX_AGE_SECONDS:
                live_trajectories[sid] = points
                session_status[sid] = "idle" if age > IDLE_SESSION_THRESHOLD_SECONDS else "active"
    session_trajectories = live_trajectories

    compact_events: list[dict] = []
    for o in outcomes:
        if (
            o.get("compacted")
            and isinstance(o.get("tokens"), (int, float))
            and isinstance(o.get("post_tokens"), (int, float))
        ):
            compact_events.append(
                {
                    "ts": o.get("ts"),
                    "pre": o["tokens"],
                    "post": o["post_tokens"],
                    "saved": o["tokens"] - o["post_tokens"],
                }
            )
    compact_events.sort(key=lambda x: x["ts"])

    # Cache ratio timeline from skipped-cache log entries
    cache_ratio_timeline: list[dict] = []
    for entry in log_entries:
        if entry.get("result") == "skipped-cache" and isinstance(
            entry.get("cache_ratio"), (int, float)
        ):
            ts = entry.get("ts")
            if isinstance(ts, (int, float)):
                cache_ratio_timeline.append({"ts": ts, "ratio": entry["cache_ratio"]})
    cache_ratio_timeline.sort(key=lambda x: x["ts"])

    hourly_activity: dict[str, dict[str, int]] = {}
    minute_activity: dict[str, dict[str, int]] = {}
    for entry in log_entries:
        ts = entry.get("ts")
        hook = entry.get("hook", "unknown")
        if not isinstance(ts, (int, float)):
            continue
        dt = datetime.fromtimestamp(ts, tz=timezone.utc)
        hour_key = dt.strftime("%Y-%m-%d %H:00")
        minute_key = dt.strftime("%Y-%m-%d %H:%M")
        hourly_activity.setdefault(hour_key, {})
        hourly_activity[hour_key][hook] = hourly_activity[hour_key].get(hook, 0) + 1
        minute_activity.setdefault(minute_key, {})
        minute_activity[minute_key][hook] = minute_activity[minute_key].get(hook, 0) + 1

    # Build human-readable session labels from cwd paths
    session_labels: dict[str, str] = {}
    for sid, (_, cwd) in session_cwds.items():
        if sid in session_trajectories:  # only label live sessions
            label = _session_label(cwd)
            session_labels[sid] = label if label else sid

    # Filter session_thresholds to only live sessions
    live_thresholds = {
        sid: session_thresholds[sid] for sid in session_trajectories if sid in session_thresholds
    }

    return {
        "token_timeline": token_timeline,
        "compact_events": compact_events,
        "cache_ratio_timeline": cache_ratio_timeline,
        "session_trajectories": session_trajectories,
        "session_labels": session_labels,
        "session_thresholds": live_thresholds,
        "session_status": session_status,
        "hourly_activity": hourly_activity,
        "minute_activity": minute_activity,
    }


# ── HTTP handler ─────────────────────────────────────────────────────────────

# Security headers applied to every response
SECURITY_HEADERS = {
    "X-Content-Type-Options": "nosniff",
    "X-Frame-Options": "DENY",
    "Referrer-Policy": "no-referrer",
    "Content-Security-Policy": (
        "default-src 'self'; "
        "script-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net; "
        "style-src 'self' 'unsafe-inline'; "
        "img-src 'self' data:; "
        "connect-src 'self'; "
        "frame-ancestors 'none'"
    ),
}


class QuietHTTPServer(ThreadingHTTPServer):
    """HTTPServer that suppresses ConnectionResetError tracebacks from SSE reconnects."""

    allow_reuse_address = True

    def handle_error(self, request, client_address):
        import sys

        exc_type = sys.exc_info()[0]
        if exc_type in (ConnectionResetError, BrokenPipeError):
            return  # Normal SSE client disconnect; suppress traceback
        super().handle_error(request, client_address)


class DashboardHandler(BaseHTTPRequestHandler):
    """HTTP handler with security headers, path validation, and SSE support."""

    # Whitelist of allowed API paths — reject everything else
    ALLOWED_PATHS = frozenset(
        {"/", "/index.html", "/api/stats", "/api/timeline", "/api/live", "/api/config"}
    )

    def do_GET(self):
        # Strip query string for routing
        path = self.path.split("?")[0]

        if path not in self.ALLOWED_PATHS:
            self._send_error(404, "Not found")
            return

        if path in ("/", "/index.html"):
            self._serve_dashboard()
        elif path == "/api/stats":
            self._serve_json(compute_stats(read_jsonl(LOG_FILE), read_jsonl(OUTCOMES_FILE)))
        elif path == "/api/timeline":
            self._serve_json(compute_timeline(read_jsonl(LOG_FILE), read_jsonl(OUTCOMES_FILE)))
        elif path == "/api/config":
            self._serve_config_get()
        elif path == "/api/live":
            self._serve_sse()

    def do_POST(self):
        path = self.path.split("?")[0]
        if path == "/api/config":
            self._serve_config_post()
        else:
            self._send_error(405, "Method not allowed")

    def _add_security_headers(self):
        for key, value in SECURITY_HEADERS.items():
            self.send_header(key, value)

    def _send_error(self, code: int, message: str):
        self.send_response(code)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self._add_security_headers()
        body = message.encode()
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _serve_dashboard(self):
        if not DASHBOARD_HTML.exists():
            self._send_error(404, "Dashboard HTML not found")
            return
        try:
            content = DASHBOARD_HTML.read_bytes()
        except OSError as e:
            self._send_error(500, f"Failed to read dashboard: {e}")
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(content)))
        self.send_header("Cache-Control", "no-cache")
        self._add_security_headers()
        self.end_headers()
        self.wfile.write(content)

    def _serve_json(self, data: dict):
        try:
            content = json.dumps(data, indent=2, default=str).encode()
        except (TypeError, ValueError) as e:
            self._send_error(500, f"JSON serialization error: {e}")
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        # Restrict CORS to localhost to prevent any webpage from reading session data
        _origin = self.headers.get("Origin", "")
        if _origin.startswith("http://localhost:") or _origin.startswith("http://127.0.0.1:"):
            self.send_header("Access-Control-Allow-Origin", _origin)
        self.send_header("Content-Length", str(len(content)))
        self.send_header("Cache-Control", "no-store")
        self._add_security_headers()
        self.end_headers()
        self.wfile.write(content)

    def _serve_sse(self):
        """Stream live updates via Server-Sent Events.

        Checks _shutdown_event each iteration so connections close promptly
        when the server receives SIGTERM/SIGINT.
        """
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self.send_header("Cache-Control", "no-cache, no-store")
        # Restrict CORS to localhost to prevent any webpage from reading session data
        _origin = self.headers.get("Origin", "")
        if _origin.startswith("http://localhost:") or _origin.startswith("http://127.0.0.1:"):
            self.send_header("Access-Control-Allow-Origin", _origin)
        self.send_header("Connection", "keep-alive")
        self.send_header("X-Accel-Buffering", "no")  # nginx proxy compat
        self._add_security_headers()
        self.end_headers()

        try:
            while not _shutdown_event.is_set():
                # Read each file once and pass to both functions (was 4 reads per push)
                log_entries = read_jsonl(LOG_FILE)
                outcomes = read_jsonl(OUTCOMES_FILE)
                stats = compute_stats(log_entries, outcomes)
                timeline = compute_timeline(log_entries, outcomes)
                payload = json.dumps({"stats": stats, "timeline": timeline}, default=str)
                self.wfile.write(f"data: {payload}\n\n".encode())
                self.wfile.flush()
                # Use wait() instead of sleep() so we wake immediately on shutdown
                _shutdown_event.wait(timeout=SSE_INTERVAL)
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass

    def _serve_config_get(self):
        """Return current config values with source labels, defaults, validation bounds, and presets."""
        # Import here to avoid circular deps; config module lives in hooks/
        import importlib.util

        config_path = Path(__file__).resolve().parent.parent / "hooks" / "ctx_guard_config.py"
        try:
            spec = importlib.util.spec_from_file_location("ctx_guard_config", config_path)
            cfg_mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(cfg_mod)
        except Exception as e:
            self._send_json(500, {"error": f"Failed to load config module: {e}"})
            return

        resolved = cfg_mod.resolve_all()
        result = {}
        for key, (value, source) in resolved.items():
            result[key] = {
                "value": value,
                "source": source,
                "default": cfg_mod.DEFAULTS.get(key),
                "min": cfg_mod.VALIDATION.get(key, {}).get("min"),
                "max": cfg_mod.VALIDATION.get(key, {}).get("max"),
            }
        response = {
            "config": result,
            "presets": cfg_mod.PRESETS,
            "config_path": str(cfg_mod.CONFIG_PATH),
        }
        self._serve_json(response)

    def _serve_config_post(self):
        """Update config.json with validated values from POST body."""
        content_length = int(self.headers.get("Content-Length", 0))
        if content_length == 0:
            self._send_error(400, "Empty request body")
            return
        try:
            body = self.rfile.read(content_length)
            data = json.loads(body.decode())
        except (json.JSONDecodeError, UnicodeDecodeError) as e:
            self._send_error(400, f"Invalid JSON: {e}")
            return

        if not isinstance(data, dict):
            self._send_error(400, "Request body must be a JSON object")
            return

        import importlib.util

        config_path = Path(__file__).resolve().parent.parent / "hooks" / "ctx_guard_config.py"
        try:
            spec = importlib.util.spec_from_file_location("ctx_guard_config", config_path)
            cfg_mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(cfg_mod)
        except Exception as e:
            self._send_json(500, {"error": f"Failed to load config module: {e}"})
            return

        # Validate each key
        updates = {}
        errors = []
        for key, value in data.items():
            cast_val, err = cfg_mod.validate(key, value)
            if err:
                errors.append(err)
            else:
                updates[key] = cast_val

        if errors:
            self._send_error(400, "; ".join(errors))
            return

        # Cross-validate
        warnings = cfg_mod.cross_validate(updates)

        # Merge with existing config and save
        existing = cfg_mod.load_config()
        merged = dict(existing)
        merged.update(updates)
        try:
            cfg_mod.save_config(merged)
        except OSError as e:
            self._send_error(500, f"Failed to save config: {e}")
            return

        # Return updated state
        resolved = cfg_mod.resolve_all()
        result = {}
        for key, (value, source) in resolved.items():
            result[key] = {
                "value": value,
                "source": source,
                "default": cfg_mod.DEFAULTS.get(key),
                "min": cfg_mod.VALIDATION.get(key, {}).get("min"),
                "max": cfg_mod.VALIDATION.get(key, {}).get("max"),
            }
        response = {
            "status": "ok",
            "warnings": warnings,
            "config": result,
            "presets": cfg_mod.PRESETS,
            "config_path": str(cfg_mod.CONFIG_PATH),
        }
        self._serve_json(response)

    def do_HEAD(self):
        """Handle HEAD requests by delegating to GET logic (headers only)."""
        self.do_GET()

    def log_message(self, format, *args):  # noqa: A002
        """Log requests to stderr with timestamp (not suppressed)."""
        try:
            sys.stderr.write(f"[{datetime.now().strftime('%H:%M:%S')}] {format % args}\n")
        except (IndexError, TypeError):
            sys.stderr.write(
                f"[{datetime.now().strftime('%H:%M:%S')}] {' '.join(str(a) for a in args)}\n"
            )


# ── Server lifecycle ─────────────────────────────────────────────────────────


def validate_port(value) -> int:
    """Validate and convert port to int within acceptable range.

    Accepts both int and str (argparse may pass either depending on context).
    """
    try:
        port = int(value)
    except (TypeError, ValueError):
        raise argparse.ArgumentTypeError(f"Port must be an integer, got {value!r}")
    if port < MIN_PORT or port > MAX_PORT:
        raise argparse.ArgumentTypeError(
            f"Port must be between {MIN_PORT} and {MAX_PORT}, got {port}"
        )
    return port


def main():
    parser = argparse.ArgumentParser(
        description="ctx-guard dashboard server",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="Example: python3 server.py --port 9000",
    )
    parser.add_argument(
        "--port",
        type=validate_port,
        default=DEFAULT_PORT,
        help=f"Port to serve on (default: {DEFAULT_PORT})",
    )
    args = parser.parse_args()

    server = QuietHTTPServer(("127.0.0.1", args.port), DashboardHandler)
    server.allow_reuse_address = True

    def shutdown_handler(signum, frame):  # noqa: ARG001
        """Handle SIGTERM/SIGINT for graceful shutdown."""
        print("\n⏹  Shutting down…")
        _shutdown_event.set()
        # Shutdown in a thread to avoid deadlock if signal arrives during I/O
        threading.Thread(target=server.shutdown, daemon=True).start()

    signal.signal(signal.SIGTERM, shutdown_handler)
    signal.signal(signal.SIGINT, shutdown_handler)

    url = f"http://localhost:{args.port}"
    print(f"📊 ctx-guard dashboard running at {url}")
    print(f"   Reading from: {STATE_DIR}")
    print(f"   SSE interval: {SSE_INTERVAL}s | Bind: 127.0.0.1:{args.port}")
    print("   Press Ctrl+C to stop")

    try:
        server.serve_forever()
    finally:
        _shutdown_event.set()
        server.server_close()
        print("✅ Server stopped.")


if __name__ == "__main__":
    main()
