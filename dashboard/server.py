#!/usr/bin/env python3
"""Lightweight HTTP server serving the ctx-guard dashboard and JSON API.

Usage:
    python3 dashboard/server.py              # serves on http://localhost:8765
    python3 dashboard/server.py --port 9000  # custom port
    python3 dashboard/server.py --no-recover # never touch a port conflict's owner

Endpoints:
    GET /                → dashboard HTML (inline, no external deps except Chart.js CDN)
    GET /api/stats       → aggregated statistics as JSON
    GET /api/timeline    → per-event timeline data for charts
    GET /api/info        → server identity, version, uptime and data files
    GET /api/live        → Server-Sent Events stream (updates every 5s)
    GET /api/health      → identity check: {"status":"ok","server":"ctx-guard-dashboard"}
    GET /api/about       → version, install/update dates, server uptime, project links
    The three data endpoints accept ?days=N to limit every section to the last N days.

Port conflicts:
    When the port is already taken, the server probes it: a healthy ctx-guard
    dashboard is reused (never killed), a stale one is SIGTERM'd (then SIGKILL'd)
    and the bind retried once. Anything else leaves a clear error and exit 2.

Security:
    - Binds to 127.0.0.1 only (no external access)
    - Path traversal protection on all file reads
    - Security headers on all responses (CSP, X-Content-Type-Options, etc.)
    - Input validation on port argument
    - Graceful shutdown on SIGTERM/SIGINT with active SSE connection cleanup
"""

from __future__ import annotations

import argparse
import contextlib
import errno
import glob
import json
import math
import os
import re
import signal
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, HTTPServer, ThreadingHTTPServer  # noqa: F401 — re-exported for tests
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

# ── Configuration ────────────────────────────────────────────────────────────

STATE_DIR = Path.home() / ".claude" / "context-guard"
LOG_FILE = STATE_DIR / "log.jsonl"
OUTCOMES_FILE = STATE_DIR / "session-outcomes.jsonl"
PID_FILE = STATE_DIR / "dashboard.pid"
PROJECTS_DIR = Path.home() / ".claude" / "projects"
DASHBOARD_HTML = Path(__file__).resolve().parent / "index.html"
DASHBOARD_DIST = DASHBOARD_HTML.parent / "dist"
VERSION_FILE = Path.home() / ".claude" / "scripts" / "VERSION"
REPO_URL = "https://github.com/dimcher/context-guard"

# Set once at import: the wall-clock time this server process started.
SERVER_START_EPOCH = time.time()

STARTED_AT = time.time()
VERSION_EDGE = " \t\r\x0b\x0c"
UNKNOWN_VERSION = "unknown"
DEFAULT_PORT = 8765
MIN_PORT = 1024
MAX_PORT = 65535
MAX_BODY_BYTES = 64 * 1024
SSE_INTERVAL = 5  # seconds between SSE pushes

# Global flag for graceful SSE shutdown
_shutdown_event = threading.Event()

# Session-id prefix length — used consistently across stats and timeline
SESSION_ID_PREFIX_LEN = 12

# Live/idle session thresholds
LIVE_SESSION_MAX_AGE_SECONDS = 14400  # 4 hours — keep sessions visible during long breaks
IDLE_SESSION_THRESHOLD_SECONDS = 1800  # 30 min — mark as idle after this, but don't hide
CLOSED_SESSION_SHOW_SECONDS = 600

# Implicit compaction detection thresholds
IMPLICIT_COMPACT_MIN_DROP = 10000
IMPLICIT_COMPACT_MAX_GAP = 600  # seconds
EXPLICIT_COMPACT_MARGIN_SECONDS = 60


# ── Data layer ───────────────────────────────────────────────────────────────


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


def _validate_path(path: Path, root: Path | None = None) -> Path | None:
    """Resolve a path and return it only if it exists inside root (default STATE_DIR)."""
    try:
        resolved = path.resolve()
        resolved.relative_to((root or STATE_DIR).resolve())
    except (OSError, ValueError):
        return None
    return resolved if resolved.exists() else None


YEAR_3000 = 32503680000
NAME_FIELDS = ("hook", "result", "session_id")


def _has_real_time(row: dict) -> bool:
    """False for a number no clock wrote: NaN, negative, or milliseconds, which no date can show."""
    ts = row.get("ts")
    return not isinstance(ts, (int, float)) or 0 <= ts < YEAR_3000


def _is_usable_row(row) -> bool:
    """One damaged log line must not take the whole dashboard down, so it is left out like a line that is not JSON."""
    if not isinstance(row, dict) or not _has_real_time(row):
        return False
    return not any(isinstance(row.get(name), (list, dict)) for name in NAME_FIELDS)


def _append_object_row(records: list[dict], line) -> None:
    try:
        row = json.loads(line)
    except (json.JSONDecodeError, ValueError):
        return
    if _is_usable_row(row):
        records.append(row)


def read_jsonl(path: Path) -> list[dict]:
    """Read a JSONL file safely, skipping malformed lines.

    Returns an empty list if the file doesn't exist or can't be read.
    Never raises — dashboard must degrade gracefully with missing data.
    """
    records: list[dict] = []
    resolved = _validate_path(path)
    if resolved is None:
        return records
    try:
        with open(resolved, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                _append_object_row(records, line)
    except OSError:
        pass
    return records


def _parse_jsonl_lines(raw: bytes) -> list[dict]:
    records: list[dict] = []
    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        _append_object_row(records, line)
    return records


class IncrementalJsonlReader:
    """Reads new lines from a JSONL file incrementally by tracking byte offset.

    On each call to read_new(), returns only records appended since the last call.
    A trailing partial line is left for the next call. Truncation or replacement of
    the file resets to the beginning and sets `rotated` until the next call.
    """

    def __init__(self, path: Path):
        self._path = path
        self._offset = 0
        self._inode: int | None = None
        self.rotated = False

    def _was_replaced(self, stat: os.stat_result) -> bool:
        if self._inode is None:
            return False
        return stat.st_ino != self._inode or stat.st_size < self._offset

    def _read_complete_lines(self, resolved: Path) -> bytes:
        with open(resolved, "rb") as f:
            f.seek(self._offset)
            chunk = f.read()
        end = chunk.rfind(b"\n") + 1
        self._offset += end
        return chunk[:end]

    def read_new(self) -> list[dict]:
        """Return records appended since the last read."""
        self.rotated = False
        resolved = _validate_path(self._path)
        if resolved is None:
            self._forget_vanished_file()
            return []
        try:
            stat = resolved.stat()
            if self._was_replaced(stat):
                self._offset = 0
                self.rotated = True
            self._inode = stat.st_ino
            if stat.st_size <= self._offset:
                return []
            return _parse_jsonl_lines(self._read_complete_lines(resolved))
        except FileNotFoundError:
            self._forget_vanished_file()
            return []
        except OSError:
            return []

    def _forget_vanished_file(self) -> None:
        self._offset = 0
        self._inode = None
        self.rotated = True

    def read_all(self) -> list[dict]:
        """Read entire file from start (for initial load or non-incremental use)."""
        self._offset = 0
        self._inode = None
        return self.read_new()


class CachedJsonl:
    """Parsed records of one JSONL file, shared by all requests.

    Only bytes appended since the last call are parsed. The returned list is
    replaced, never mutated, so callers may iterate it without a lock.
    """

    def __init__(self, path: Path):
        self._reader = IncrementalJsonlReader(path)
        self._records: list[dict] = []
        self._lock = threading.Lock()

    def records(self) -> list[dict]:
        with self._lock:
            fresh = self._reader.read_new()
            if self._reader.rotated:
                self._records = fresh
            elif fresh:
                self._records = self._records + fresh
            return self._records


_caches: dict[Path, CachedJsonl] = {}
_caches_lock = threading.Lock()


def cached_records(path: Path) -> list[dict]:
    """Return parsed records for path, parsing only what was appended since last call."""
    with _caches_lock:
        cache = _caches.setdefault(path, CachedJsonl(path))
    return cache.records()


def filter_recent(records: list[dict], days: int, now: float | None = None) -> list[dict]:
    """Keep records from the last `days` days; days <= 0 keeps everything."""
    if days <= 0:
        return records
    cutoff = (time.time() if now is None else now) - days * 86400
    return [r for r in records if isinstance(r.get("ts"), (int, float)) and r["ts"] >= cutoff]


MAX_FILTER_DAYS = 3650


def parse_days(query: str) -> int:
    """Read the ?days=N filter from a query string; invalid or missing means 0 (all time)."""
    values = parse_qs(query).get("days", [])
    if not values or not (values[0].isascii() and values[0].isdigit()):
        return 0
    return min(int(values[0]), MAX_FILTER_DAYS)


def load_window(days: int) -> tuple[list[dict], list[dict]]:
    """Return (log entries, session outcomes) limited to the last `days` days."""
    log_entries = filter_recent(cached_records(LOG_FILE), days)
    outcomes = filter_recent(cached_records(OUTCOMES_FILE), days)
    return log_entries, outcomes


def _is_sorted_by_ts(records: list[dict]) -> bool:
    """Check if records are already sorted by 'ts' field (O(n) check)."""
    for i in range(1, len(records)):
        prev_ts = records[i - 1].get("ts", 0)
        curr_ts = records[i].get("ts", 0)
        if isinstance(prev_ts, (int, float)) and isinstance(curr_ts, (int, float)):
            if curr_ts < prev_ts:
                return False
    return True


def _note_explicit_ts(explicit_ts_by_session: dict, session_id, ts) -> None:
    """Remember when a session logged a compaction, whether or not its post_tokens are known."""
    if session_id and isinstance(ts, (int, float)):
        explicit_ts_by_session.setdefault(_short_session_id(session_id), set()).add(round(ts, 1))


def _note_unpriced(unpriced_by_session: dict, session_id, ts, logged: dict) -> None:
    """Remember a logged compaction that does not say what it saved, with its log entry."""
    if session_id and isinstance(ts, (int, float)):
        entries = unpriced_by_session.setdefault(_short_session_id(session_id), [])
        entries.append((round(ts, 1), logged))


def _has_known_savings(tokens, post_tokens) -> bool:
    return (
        isinstance(tokens, (int, float))
        and isinstance(post_tokens, (int, float))
        and tokens > post_tokens > 0
    )


def _sort_points_by_ts(points: list[tuple]) -> None:
    """Order a session's (ts, tokens) points by time when any point is earlier than the one before."""
    if any(curr[0] < prev[0] for prev, curr in zip(points, points[1:])):
        points.sort()


def _spans_explicit_compaction(implicit: dict, explicit_times) -> bool:
    """An implicit drop is the same compaction as a logged one when that one falls inside
    the two readings it was found between, give or take the margin."""
    low = implicit["start_ts"] - EXPLICIT_COMPACT_MARGIN_SECONDS
    high = implicit["ts"] + EXPLICIT_COMPACT_MARGIN_SECONDS
    return any(low <= et <= high for et in explicit_times)


def _spanned_unpriced_entry(implicit: dict, entries: list) -> dict | None:
    """The log entry of the logged compaction this drop belongs to, when that one has no savings yet."""
    spanned = [entry for et, entry in entries if _spans_explicit_compaction(implicit, (et,))]
    return spanned[0] if spanned else None


def is_real_compaction(outcome: dict) -> bool:
    """A regret record also carries compacted=True, but it is a later quality check
    on a compaction already logged, so counting it would count that compaction twice."""
    return bool(outcome.get("compacted")) and outcome.get("decision") != "regret"


def _next_lower_reading(points: list[dict], ts: float, before: float):
    """Tokens at the session's first reading after ts, if it shows a real drop."""
    later = next((p["tokens"] for p in points if p["ts"] > ts), None)
    if later is None or before - later < IMPLICIT_COMPACT_MIN_DROP:
        return None
    return later


def _explicit_marker(mark: dict, points: list[dict]) -> dict:
    post = mark["post"]
    known = isinstance(post, (int, float)) and 0 < post < mark["before"]
    after = post if known else _next_lower_reading(points, mark["ts"], mark["before"])
    return {
        "session_id": mark["session_id"],
        "ts": mark["ts"],
        "before": mark["before"],
        "after": after,
        "by": "ctx-guard",
    }


def _implicit_marker(compaction: dict) -> dict:
    return {
        "session_id": compaction["session_id"],
        "ts": compaction["start_ts"],
        "before": compaction["before"],
        "after": compaction["after"],
        "by": None,
    }


def compaction_markers(
    explicit_marks: list[dict], implicit: list[dict], trajectories: dict[str, list[dict]]
) -> list[dict]:
    """One marker per compaction of a session on the chart: where it started, and the
    tokens before and after (after is None when no later reading shows the drop)."""
    explicit = [
        _explicit_marker(m, trajectories[m["session_id"]])
        for m in explicit_marks
        if m["session_id"] in trajectories
    ]
    found = [_implicit_marker(c) for c in implicit if c["session_id"] in trajectories]
    return sorted(explicit + found, key=lambda m: m["ts"])


def _note_last_seen(last_seen: dict[str, float], outcome: dict) -> None:
    """Any reading counts as activity, also the zero-token ones a session writes right after it compacts."""
    session_id = outcome.get("session_id", "")
    ts = outcome.get("ts")
    if session_id and isinstance(ts, (int, float)):
        short_id = _short_session_id(session_id)
        last_seen[short_id] = max(ts, last_seen.get(short_id, ts))


def _note_compaction(
    last_compaction: dict[str, tuple[float, int]], short_id: str, ts, post_tokens
) -> None:
    if not isinstance(post_tokens, (int, float)) or post_tokens <= 0:
        return
    if short_id not in last_compaction or ts >= last_compaction[short_id][0]:
        last_compaction[short_id] = (ts, int(post_tokens))


def _add_post_compaction_points(
    trajectories: dict[str, list[dict]], last_compaction: dict[str, tuple[float, int]]
) -> None:
    """A compacted session logs zero-token readings until its next reply, so its line would
    end on the count from before the compaction. End it on the logged post-compaction count
    instead, unless a real reading came later."""
    for sid, (ts, post) in last_compaction.items():
        points = trajectories.get(sid)
        if points and ts >= points[-1]["ts"] and post < points[-1]["tokens"]:
            points.append({"ts": ts, "tokens": post})


SESSION_STATE_CACHE_SECONDS = 5
SESSION_START_MATCH_SECONDS = 120
SESSION_PS_TIMEOUT_SECONDS = 10
ENDED_KEEP_SECONDS = 24 * 3600
CLAUDE_COMMANDS = ("claude", "node")
WORKING_STATUSES = ("busy", "shell")
PROCESS_GONE = "gone"
PS_LINE_EDGE = " \t\r\x0b\x0c"
INT64_MAX = 2**63 - 1
ProcessTable = dict[int, dict]
SessionState = tuple[frozenset[str], frozenset[str], frozenset[str], frozenset[str] | None]
_session_state_cache: dict = {
    "key": None,
    "at": 0.0,
    "value": (frozenset(), frozenset(), frozenset(), None),
}
_session_state_lock = threading.Lock()


def _sessions_dir() -> str:
    return os.path.join(os.path.expanduser("~"), ".claude", "sessions")


def _ended_path() -> Path:
    return STATE_DIR / "ended-sessions.json"


def _read_session_file(path: str) -> dict | None:
    try:
        with open(path) as handle:
            data = json.load(handle)
    except (OSError, ValueError):
        return None
    return data if isinstance(data, dict) else None


def _digits(text: str) -> int:
    if not re.fullmatch(r"[0-9]+", text):
        raise ValueError(text)
    return int(text)


def _elapsed_seconds(etime: str) -> int:
    days, dash, clock = etime.rpartition("-")
    seconds = 0
    for part in clock.split(":"):
        seconds = seconds * 60 + _digits(part)
    total = seconds + (_digits(days) if dash else 0) * 86400
    if total > INT64_MAX:
        raise ValueError(etime)
    return total


def _ps_table_output() -> subprocess.CompletedProcess | None:
    try:
        return subprocess.run(
            ["ps", "-A", "-o", "pid=,etime=,comm="],
            capture_output=True,
            text=True,
            errors="replace",
            timeout=SESSION_PS_TIMEOUT_SECONDS,
        )
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def _ps_fields(line: str) -> list[str]:
    return re.split(r"[ \t]+", line.strip(PS_LINE_EDGE), maxsplit=2)


def _is_pid_field(field: str) -> bool:
    digits = re.fullmatch(r"[0-9]+", field) is not None and len(field) <= len(str(INT64_MAX))
    return digits and int(field) <= INT64_MAX


def _process_entry(fields: list[str], now: float) -> dict | None:
    if len(fields) < 3:
        return None
    try:
        elapsed = _elapsed_seconds(fields[1])
    except ValueError:
        return None
    return {"started": now - elapsed, "command": os.path.basename(fields[2])}


def _parse_process_table(output: str, now: float) -> ProcessTable | None:
    """Facts by pid; a line that does not start with a pid (a header) is skipped, and a pid line
    that cannot be read spoils the whole table, so its process is never taken for gone."""
    table: ProcessTable = {}
    for line in re.split(r"[\r\n]", output):
        fields = _ps_fields(line)
        if not _is_pid_field(fields[0]):
            continue
        facts = _process_entry(fields, now)
        if facts is None:
            return None
        table[int(fields[0])] = facts
    return table


def _windows_table_output() -> subprocess.CompletedProcess | None:
    """One `pid elapsed_seconds name` line per process, from PowerShell.

    Windows has no `ps` unless Git Bash is installed, and the autostart entry's PATH
    may not include it, so the old ps-only table came back empty and no session was
    ever marked closed. Win32_Process.CreationDate gives the start time directly.
    The elapsed value is formatted with the invariant culture: on a decimal-comma
    locale PowerShell would otherwise print "123,45" and the whole table would fail.
    """
    script = (
        "Get-CimInstance Win32_Process | ForEach-Object { "
        "try { $elapsed = ((Get-Date) - $_.CreationDate).TotalSeconds } catch { continue }; "
        "if ($elapsed -ge 0) { "
        "\"$($_.ProcessId) $($elapsed.ToString('F3', [System.Globalization.CultureInfo]::InvariantCulture)) $($_.Name)\" } }"
    )
    for program in ("powershell", "pwsh"):
        try:
            done = subprocess.run(
                [program, "-NoProfile", "-NonInteractive", "-Command", script],
                capture_output=True,
                text=True,
                errors="replace",
                timeout=SESSION_PS_TIMEOUT_SECONDS,
            )
        except (OSError, ValueError, subprocess.SubprocessError):
            continue
        if done.returncode == 0:
            return done
    return None


def _parse_windows_table(output: str, now: float) -> ProcessTable | None:
    """Facts by pid from the PowerShell lines; a line that cannot be read spoils the
    whole table, so its process is never taken for gone. Names lose `.exe` so
    `claude.exe` matches CLAUDE_COMMANDS like `claude` does."""
    table: ProcessTable = {}
    for line in re.split(r"[\r\n]", output):
        fields = re.split(r"[ \t]+", line.strip(PS_LINE_EDGE), maxsplit=2)
        if not _is_pid_field(fields[0]):
            continue
        try:
            elapsed = float(fields[1])
        except (IndexError, ValueError):
            return None
        if elapsed < 0 or len(fields) < 3:
            return None
        name = os.path.basename(fields[2]).lower()
        if name.endswith(".exe"):
            name = name[: -len(".exe")]
        table[int(fields[0])] = {"started": now - elapsed, "command": name}
    return table


def _process_table() -> ProcessTable | None:
    """Every process's start time and command, or None when the listing failed, timed out
    or did not list this server's own process, so no file can be taken for gone."""
    if os.name == "nt":
        done = _windows_table_output()
        if done is None or done.returncode != 0:
            return None
        table = _parse_windows_table(done.stdout, time.time())
    else:
        done = _ps_table_output()
        if done is None or done.returncode != 0:
            return None
        table = _parse_process_table(done.stdout, time.time())
    return table if table is not None and os.getpid() in table else None


def _file_pid_and_start(data: dict) -> tuple[int, float] | None:
    pid = data.get("pid")
    started_ms = data.get("startedAt")
    if not isinstance(pid, int) or isinstance(pid, bool) or not 1 < pid <= INT64_MAX:
        return None
    if not isinstance(started_ms, (int, float)) or isinstance(started_ms, bool):
        return None
    try:
        return pid, started_ms / 1000
    except OverflowError:
        return pid, math.inf


def _file_process_state(data: dict, table: ProcessTable | None) -> str:
    """live, gone or unknown: gone only when ps worked and the pid is absent or began at another
    time; a matching start with an unexpected command name proves nothing either way."""
    pid_and_start = _file_pid_and_start(data)
    if table is None or pid_and_start is None:
        return "unknown"
    facts = table.get(pid_and_start[0])
    if facts is None or abs(facts["started"] - pid_and_start[1]) > SESSION_START_MATCH_SECONDS:
        return PROCESS_GONE
    return "live" if facts["command"] in CLAUDE_COMMANDS else "unknown"


def _session_files(directory: str) -> tuple[list[dict], bool]:
    """The readable session files, and whether every file in the folder could be read."""
    paths = sorted(glob.glob(os.path.join(directory, "*.json")))
    files = [data for data in map(_read_session_file, paths) if data is not None]
    return files, len(files) == len(paths)


def _id_of(value) -> str | None:
    return value if isinstance(value, str) and value else None


def _former_session_ids(data: dict) -> set[str]:
    former = data.get("formerNames")
    entries = former if isinstance(former, list) else []
    ids = (_id_of(entry.get("sessionId")) for entry in entries if isinstance(entry, dict))
    return {sid for sid in ids if sid}


def _current_session_ids(files: list[dict]) -> set[str]:
    return {sid for sid in (_id_of(data.get("sessionId")) for data in files) if sid}


def _detected_ended_ids(files: list[dict]) -> set[str]:
    former = set().union(*map(_former_session_ids, files)) if files else set()
    return former - _current_session_ids(files)


def _ids_with_status(files: list[dict], statuses: tuple[str, ...]) -> frozenset[str]:
    ids = (_id_of(data.get("sessionId")) for data in files if data.get("status") in statuses)
    return frozenset(_short_session_id(sid) for sid in ids if sid)


def _working_session_ids(files: list[dict]) -> frozenset[str]:
    return _ids_with_status(files, WORKING_STATUSES)


def _idle_session_ids(files: list[dict]) -> frozenset[str]:
    return _ids_with_status(files, ("idle",))


def _load_ended(now: float) -> dict[str, int]:
    try:
        with open(_ended_path()) as handle:
            saved = json.load(handle)
    except (OSError, ValueError):
        return {}
    if not isinstance(saved, dict):
        return {}
    numbers = {
        key: int(seen)
        for key, seen in saved.items()
        if isinstance(seen, (int, float)) and not isinstance(seen, bool) and math.isfinite(seen)
    }
    return {key: seen for key, seen in numbers.items() if now - seen <= ENDED_KEEP_SECONDS}


def _save_ended(ended: dict[str, int]) -> None:
    """Writes the store through a temp file of its own, so two writers never share one half-written file."""
    path = _ended_path()
    temp_path = None
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        descriptor, temp_path = tempfile.mkstemp(dir=path.parent, prefix=".ended-sessions-")
        with os.fdopen(descriptor, "w") as handle:
            json.dump(ended, handle, sort_keys=True)
        os.replace(temp_path, path)
    except OSError:
        if temp_path:
            with contextlib.suppress(OSError):
                os.unlink(temp_path)


def _update_ended(add: set[str], forget: set[str], now: float) -> dict[str, int]:
    ended = _load_ended(now)
    before = dict(ended)
    for sid in sorted(add):
        ended.setdefault(sid, int(now))
    for sid in forget:
        ended.pop(sid, None)
    if ended != before:
        _save_ended(ended)
    return ended


def _named_session_ids(files: list[dict]) -> set[str]:
    named = _current_session_ids(files).union(*map(_former_session_ids, files))
    return {_short_session_id(sid) for sid in named}


def _open_session_ids(kept: list[dict], trusted: bool) -> frozenset[str] | None:
    """Short ids the session files not proven gone name, or None when nothing may be called closed.

    Closing needs a sessions folder, every file read (one caught mid-write could be the session's
    own) and a ps that works (not so on a platform without it); otherwise the age rule decides. A
    file whose ps check could not tell is kept, so a running session is not closed by one bad ps."""
    return frozenset(_named_session_ids(kept)) if trusted else None


def _ended_session_ids(files: list[dict], now: float) -> frozenset[str]:
    current = _current_session_ids(files)
    ended = _update_ended(_detected_ended_ids(files), current, now)
    return frozenset(_short_session_id(sid) for sid in ended if sid not in current)


def _can_close_sessions(directory: str, complete: bool, table: ProcessTable | None) -> bool:
    return complete and os.path.isdir(directory) and table is not None


def _refresh_session_state(directory: str, now: float) -> SessionState:
    """The process table is taken after the files are read: one taken before would miss a session
    that started in between and call it gone."""
    files, complete = _session_files(directory)
    table = _process_table()
    states = [_file_process_state(data, table) for data in files]
    live = [data for data, state in zip(files, states) if state == "live"]
    kept = [data for data, state in zip(files, states) if state != PROCESS_GONE]
    named = _open_session_ids(kept, _can_close_sessions(directory, complete, table))
    value = (
        _ended_session_ids(live, now),
        _working_session_ids(live),
        _idle_session_ids(live),
        named,
    )
    _session_state_cache.update(key=directory, at=now, value=value)
    return value


def _session_state() -> SessionState:
    """Short ids of sessions that ended, that are working, that say they are idle, and that a
    session file not proven gone names.

    The last value is None when closing cannot be trusted, so nothing counts as closed.

    Read at most every SESSION_STATE_CACHE_SECONDS; ended ids are also kept in ended-sessions.json for a day.
    One thread refreshes at a time, and while it does, the others get the last value instead of waiting
    on its ps calls. A missing directory or unreadable file changes nothing."""
    directory = _sessions_dir()
    if _session_state_fresh(directory, time.time()):
        return _session_state_cache["value"]
    if not _session_state_lock.acquire(blocking=False):
        if _session_state_cache["key"] == directory:
            return _session_state_cache["value"]
        _session_state_lock.acquire()
    try:
        now = time.time()
        if _session_state_fresh(directory, now):
            return _session_state_cache["value"]
        return _refresh_session_state(directory, now)
    finally:
        _session_state_lock.release()


def _session_state_fresh(directory: str, now: float) -> bool:
    cache = _session_state_cache
    return cache["key"] == directory and 0 <= now - cache["at"] < SESSION_STATE_CACHE_SECONDS


def _session_liveness(
    sid: str,
    age: float,
    ended: frozenset[str],
    busy: frozenset[str],
    idle: frozenset[str],
    named: frozenset[str] | None,
) -> str | None:
    """A session a kept file names is listed however old; only the age rule can drop one when
    closing cannot be trusted."""
    if sid in ended:
        return None
    if sid in busy:
        return "active"
    if named is not None and sid not in named:
        return "closed" if age <= CLOSED_SESSION_SHOW_SECONDS else None
    if sid in idle:
        return "idle"
    if named is None and age > LIVE_SESSION_MAX_AGE_SECONDS:
        return None
    return "idle" if age > IDLE_SESSION_THRESHOLD_SECONDS else "active"


def _classify_sessions(
    trajectories: dict[str, list[dict]], last_seen: dict[str, float], now: float
) -> tuple[dict[str, list[dict]], dict[str, str]]:
    ended, busy, idle, named = _session_state()
    live: dict[str, list[dict]] = {}
    status: dict[str, str] = {}
    for sid, points in trajectories.items():
        if not points:
            continue
        age = now - max(points[-1]["ts"], last_seen.get(sid, 0))
        state = _session_liveness(sid, age, ended, busy, idle, named)
        if state:
            live[sid] = points
            status[sid] = state
    return live, status


RECALL_CHARS_PER_TOKEN = 4
RECALL_MAX_COUNT = 10**9


def _recall_count(value) -> int:
    """A logged count: a plain non-negative int within range, else 0."""
    if type(value) is int and 0 <= value <= RECALL_MAX_COUNT:
        return value
    return 0


def _recall_rows(log_entries: list[dict]):
    """Yield (event, row) for every row the recall hook logged."""
    for entry in log_entries:
        if entry.get("hook") == "recall" and isinstance(entry.get("event"), str):
            yield entry["event"], entry


def _recall_hit_rate(injections: int, misses: int):
    """Injections as a percent of prompts that looked for recall; None when none did."""
    attempts = injections + misses
    if not attempts:
        return None
    return round(injections / attempts * 100, 1)


def compute_recall(log_entries: list[dict]) -> dict:
    """Summarize the recall hook's index, inject, miss and error rows."""
    index_runs = chunks = injections = misses = errors = chars = 0
    sessions: set[str] = set()
    for event, row in _recall_rows(log_entries):
        if event == "recall_index":
            index_runs += 1
            chunks += _recall_count(row.get("chunks"))
        elif event == "recall_inject":
            injections += 1
            chars += _recall_count(row.get("chars"))
            session_id = row.get("session_id")
            if isinstance(session_id, str) and session_id:
                sessions.add(session_id)
        elif event == "recall_miss":
            misses += 1
        elif event == "recall_error":
            errors += 1
    return {
        "index_runs": index_runs,
        "chunks_indexed": chunks,
        "injections": injections,
        "misses": misses,
        "errors": errors,
        "hit_rate": _recall_hit_rate(injections, misses),
        "chars_injected": chars,
        "est_tokens_injected": (chars + RECALL_CHARS_PER_TOKEN // 2) // RECALL_CHARS_PER_TOKEN,
        "sessions_with_recall": len(sessions),
    }


LIVE_TAIL_BYTES = 2_000_000


def _live_tail_tokens(session_id: str) -> tuple[float, int] | None:
    """(mtime, latest main-thread token count) from the session's transcript tail.

    The Stop-hook snapshot is one turn stale; the transcript tail is current.
    Returns None when the transcript cannot be found or has no usage line in
    the tail, so the caller keeps the last snapshot instead of guessing."""
    path = _find_transcript(session_id)
    if path is None:
        return None
    try:
        mtime = path.stat().st_mtime
        size = path.stat().st_size
        start = max(0, size - LIVE_TAIL_BYTES)
        with open(path, "rb") as f:
            f.seek(start)
            data = f.read()
        if start > 0:
            nl = data.find(b"\n")
            if nl >= 0:
                data = data[nl + 1 :]
    except OSError:
        return None
    for raw in reversed(data.split(b"\n")):
        if not raw.strip():
            continue
        try:
            entry = json.loads(raw)
        except ValueError:
            continue
        if not isinstance(entry, dict):
            continue
        if entry.get("isCompactSummary") or (
            entry.get("type") == "system" and entry.get("subtype") == "compact_boundary"
        ):
            return (mtime, 0)
        message = entry.get("message")
        if not isinstance(message, dict) or entry.get("isSidechain"):
            continue
        if message.get("model") == "<synthetic>":
            continue
        usage = message.get("usage")
        if not isinstance(usage, dict) or not usage:
            continue
        total = sum(
            usage.get(key)
            for key in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens")
            if isinstance(usage.get(key), (int, float)) and not isinstance(usage.get(key), bool)
        )
        if total:
            return (mtime, int(total))
    return None


def compute_dashboard_data(log_entries: list[dict], outcomes: list[dict]) -> dict:
    """Compute both stats and timeline in a single pass over outcomes.

    Consolidates what was previously 8 separate iterations over outcomes
    into one pass that accumulates all needed state simultaneously.
    Also does a single pass over log_entries for hook stats and cache ratios.

    Returns {"stats": {...}, "timeline": {...}}.
    """
    # ── Single pass over outcomes ────────────────────────────────────────────
    token_timeline: list[dict] = []
    session_trajectories: dict[str, list[dict]] = {}
    session_cwds: dict[str, tuple[float, str]] = {}  # short_id -> (latest_ts, cwd)
    session_thresholds: dict[str, dict] = {}  # short_id -> {threshold, ceiling}
    compact_events: list[dict] = []

    # Stats accumulators
    total_outcomes = len(outcomes)
    compacted_count = 0
    total_savings = 0
    savings_list: list[int] = []
    token_values: list[float] = []
    threshold: float | None = None
    ceiling: float | None = None

    # Implicit compaction detection: per-session ordered points
    session_points: dict[str, list[tuple[float, int]]] = {}
    # Explicit compaction timestamps per session (for dedup)
    priced_ts_by_session: dict[str, set[float]] = {}
    unpriced_by_session: dict[str, list[tuple[float, dict]]] = {}
    explicit_marks: list[dict] = []
    session_full_ids: dict[str, str] = {}
    logged_compactions: list[dict] = []
    session_last_seen: dict[str, float] = {}
    last_compaction: dict[str, tuple[float, int]] = {}

    for o in outcomes:
        ts = o.get("ts")
        tokens = o.get("tokens", 0)
        session_id = o.get("session_id", "")
        cwd = o.get("cwd", "")
        is_compacted = is_real_compaction(o)
        post_tokens = o.get("post_tokens")
        _note_last_seen(session_last_seen, o)

        # ── Token timeline + session trajectories ────────────────────────────
        if isinstance(ts, (int, float)) and isinstance(tokens, (int, float)) and tokens > 0:
            point = {
                "ts": ts,
                "tokens": tokens,
                "compacted": is_compacted,
                "post_tokens": post_tokens,
            }
            token_timeline.append(point)

            if session_id:
                short_id = _short_session_id(session_id)
                if short_id not in session_trajectories:
                    session_trajectories[short_id] = []
                session_trajectories[short_id].append({"ts": ts, "tokens": tokens})

                session_full_ids[short_id] = session_id

                if is_compacted:
                    explicit_marks.append(
                        {"session_id": short_id, "ts": ts, "before": tokens, "post": post_tokens}
                    )
                    _note_compaction(last_compaction, short_id, ts, post_tokens)

                # Track latest cwd for label derivation
                if cwd and (short_id not in session_cwds or ts > session_cwds[short_id][0]):
                    session_cwds[short_id] = (ts, cwd)

                # Per-session threshold/ceiling (most recent non-zero wins)
                t = o.get("threshold")
                c = o.get("ceiling")
                if short_id not in session_thresholds:
                    session_thresholds[short_id] = {"threshold": None, "ceiling": None}
                if isinstance(t, (int, float)) and t > 0:
                    session_thresholds[short_id]["threshold"] = t
                if isinstance(c, (int, float)) and c > 0:
                    session_thresholds[short_id]["ceiling"] = c

                # Accumulate session points for implicit compaction detection
                if short_id not in session_points:
                    session_points[short_id] = []
                session_points[short_id].append((ts, int(tokens)))

            # ── Stats: token values (independent of ts presence) ─────────────
        if isinstance(tokens, (int, float)) and tokens > 0:
            token_values.append(tokens)

        # ── Stats: compaction tracking ───────────────────────────────────────
        if is_compacted:
            compacted_count += 1
            logged = {
                "session_id": _short_session_id(session_id) if session_id else None,
                "saved": _saved(tokens, post_tokens),
            }
            logged_compactions.append(logged)
            has_savings = _has_known_savings(tokens, post_tokens)
            if has_savings:
                _note_explicit_ts(priced_ts_by_session, session_id, ts)
            else:
                _note_unpriced(unpriced_by_session, session_id, ts, logged)
            if has_savings:
                saved = int(tokens - post_tokens)
                total_savings += saved
                savings_list.append(saved)

                # Compact event for timeline
                compact_events.append(
                    {
                        "ts": ts,
                        "pre": tokens,
                        "post": post_tokens,
                        "saved": tokens - post_tokens,
                    }
                )

        # ── Stats: global threshold/ceiling (most recent non-zero, reverse scan logic) ──
        # Since we iterate forward, keep overwriting — last non-zero wins
        t = o.get("threshold")
        c = o.get("ceiling")
        if isinstance(t, (int, float)) and t > 0:
            threshold = t
        if isinstance(c, (int, float)) and c > 0:
            ceiling = c

    # ── Implicit compaction detection ────────────────────────────────────────
    implicit_compactions: list[dict] = []
    for sid, points in session_points.items():
        _sort_points_by_ts(points)
        for i in range(1, len(points)):
            prev_ts, prev_tokens = points[i - 1]
            curr_ts, curr_tokens = points[i]
            drop = prev_tokens - curr_tokens
            gap = curr_ts - prev_ts
            if drop >= IMPLICIT_COMPACT_MIN_DROP and gap <= IMPLICIT_COMPACT_MAX_GAP:
                implicit_compactions.append(
                    {
                        "ts": curr_ts,
                        "start_ts": prev_ts,
                        "session_id": sid,
                        "before": prev_tokens,
                        "after": curr_tokens,
                        "saved": drop,
                        "gap_seconds": round(gap),
                    }
                )

    # Deduplicate: remove implicit compactions overlapping with explicit ones
    deduped_compactions: list[dict] = []
    absorbed_savings: list[int] = []
    for ic in implicit_compactions:
        sid = ic["session_id"]
        if _spans_explicit_compaction(ic, priced_ts_by_session.get(sid, set())):
            continue
        entry = _spanned_unpriced_entry(ic, unpriced_by_session.get(sid, []))
        if entry is not None:
            if entry["saved"] is None:
                entry["saved"] = ic["saved"]
                absorbed_savings.append(ic["saved"])
            continue
        deduped_compactions.append(ic)

    # Merge deduplicated implicit compactions into savings totals
    for saved in absorbed_savings:
        total_savings += saved
        savings_list.append(saved)
    for ic in deduped_compactions:
        total_savings += ic["saved"]
        savings_list.append(ic["saved"])
    compacted_count += len(deduped_compactions)
    logged_compactions += [
        {"session_id": ic["session_id"], "saved": ic["saved"]} for ic in deduped_compactions
    ]

    avg_savings = total_savings / len(savings_list) if savings_list else 0
    max_savings = max(savings_list) if savings_list else 0
    avg_tokens = sum(token_values) / len(token_values) if token_values else 0
    max_tokens = max(token_values) if token_values else 0

    # ── Single pass over log_entries ─────────────────────────────────────────
    hook_stats: dict[str, dict] = {}
    hook_latest_error: dict[str, dict] = {}  # hook -> {message, ts} (inline tracking)
    cache_ratio_timeline: list[dict] = []
    hourly_activity: dict[str, dict[str, int]] = {}
    minute_activity: dict[str, dict[str, int]] = {}
    idle_entries_count = 0
    idle_sent = 0
    idle_confirmed = 0
    idle_skipped = 0
    skip_reasons: dict[str, int] = {}

    for entry in log_entries:
        hook = entry.get("hook", "unknown")
        result = entry.get("result", "unknown")
        entry_ts = entry.get("ts")

        # Hook stats
        if hook not in hook_stats:
            hook_stats[hook] = {"total": 0, "results": {}, "errors": 0, "last_ts": None}
        hook_stats[hook]["total"] += 1
        _note_last_ts(hook_stats[hook], entry_ts)
        hook_stats[hook]["results"][result] = hook_stats[hook]["results"].get(result, 0) + 1

        # Error tracking: keep only the most recent error per hook (no list, no sort)
        if result in ("error", "worker-error", "worker-error-after-send"):
            hook_stats[hook]["errors"] += 1
            error_msg = entry.get("error", "Unknown error")
            existing = hook_latest_error.get(hook)
            if existing is None or (
                isinstance(entry_ts, (int, float))
                and isinstance(existing.get("ts"), (int, float))
                and entry_ts > existing["ts"]
            ):
                hook_latest_error[hook] = {"message": error_msg, "ts": entry_ts}

        # Cache ratio timeline
        if result == "skipped-cache" and isinstance(entry.get("cache_ratio"), (int, float)):
            if isinstance(entry_ts, (int, float)):
                cache_ratio_timeline.append({"ts": entry_ts, "ratio": entry["cache_ratio"]})

        # Hourly/minute activity
        if isinstance(entry_ts, (int, float)):
            dt = datetime.fromtimestamp(entry_ts)
            hour_key = dt.strftime("%Y-%m-%d %H:00")
            minute_key = dt.strftime("%Y-%m-%d %H:%M")
            hourly_activity.setdefault(hour_key, {})
            hourly_activity[hour_key][hook] = hourly_activity[hour_key].get(hook, 0) + 1
            minute_activity.setdefault(minute_key, {})
            minute_activity[minute_key][hook] = minute_activity[minute_key].get(hook, 0) + 1

        # Idle-compact stats
        if hook == "idle-compact":
            idle_entries_count += 1
            if result == "sent":
                idle_sent += 1
            elif result == "compact-confirmed":
                idle_confirmed += 1
            elif str(result).startswith("skipped"):
                idle_skipped += 1
            if str(result).startswith("skipped") or result in (
                "activity-during-wait",
                "screen-not-safe",
                "no-transcript",
                "needs-compact",
                "queued",
            ):
                skip_reasons[result] = skip_reasons.get(result, 0) + 1

    # Attach latest error to hook stats
    for hook, err in hook_latest_error.items():
        if hook in hook_stats:
            hook_stats[hook]["last_error"] = err["message"]
            hook_stats[hook]["last_error_ts"] = err.get("ts")

    # ── Sort timelines (skip if already sorted) ────────────────────────────
    if not _is_sorted_by_ts(token_timeline):
        token_timeline.sort(key=lambda x: x["ts"])
    if not _is_sorted_by_ts(compact_events):
        compact_events.sort(key=lambda x: x["ts"])
    if not _is_sorted_by_ts(cache_ratio_timeline):
        cache_ratio_timeline.sort(key=lambda x: x["ts"])

    # Sort session trajectories (skip if already sorted)
    for sid in session_trajectories:
        traj = session_trajectories[sid]
        if len(traj) > 1 and not _is_sorted_by_ts(traj):
            traj.sort(key=lambda x: x["ts"])
    _add_post_compaction_points(session_trajectories, last_compaction)

    # ── Live tail: current tokens from the transcript, not the last Stop ──
    for sid, points in session_trajectories.items():
        full_id = session_full_ids.get(sid)
        if not full_id or not points:
            continue
        live = _live_tail_tokens(full_id)
        if live and live[0] > points[-1]["ts"]:
            points.append({"ts": live[0], "tokens": live[1]})

    # ── Session liveness classification ──────────────────────────────────────
    live_trajectories, session_status = _classify_sessions(
        session_trajectories, session_last_seen, time.time()
    )

    # Build session labels from cwd paths
    session_labels: dict[str, str] = {}
    for sid, (_, cwd) in session_cwds.items():
        if sid in live_trajectories:
            label = _session_label(cwd)
            session_labels[sid] = label if label else sid

    # Filter thresholds to live sessions only
    live_thresholds = {
        sid: session_thresholds[sid] for sid in live_trajectories if sid in session_thresholds
    }

    # ── Assemble results ─────────────────────────────────────────────────────
    stats = {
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
            "events": deduped_compactions[-20:],
        },
        "idle_compact": {
            "total_invocations": idle_entries_count,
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
        "recall": compute_recall(log_entries),
    }

    timeline = {
        "token_timeline": token_timeline,
        "compact_events": compact_events,
        "cache_ratio_timeline": cache_ratio_timeline,
        "session_trajectories": live_trajectories,
        "session_ids": {sid: session_full_ids[sid] for sid in live_trajectories},
        "compaction_markers": compaction_markers(
            explicit_marks, deduped_compactions, live_trajectories
        ),
        "session_labels": session_labels,
        "session_thresholds": live_thresholds,
        "session_status": session_status,
        "hourly_activity": hourly_activity,
        "minute_activity": minute_activity,
    }

    sessions = {
        sid: {"id": session_full_ids[sid], "since": points[0]["ts"]}
        for sid, points in session_trajectories.items()
        if points and sid in session_full_ids
    }
    return {
        "stats": stats,
        "timeline": timeline,
        "_sessions": sessions,
        "_logged_compactions": logged_compactions,
    }


# Backward-compatible wrappers for direct API endpoints
def compute_stats(log_entries: list[dict], outcomes: list[dict]) -> dict:
    """Compute aggregate statistics from log and outcome records."""
    return compute_dashboard_data(log_entries, outcomes)["stats"]


def _file_mtime_epoch(path: Path) -> float | None:
    """Last-modified time of a file as epoch seconds, or None when unreadable."""
    try:
        return path.stat().st_mtime
    except OSError:
        return None


def _first_logged_ts(path: Path) -> float | None:
    """The ts of the first well-formed log line, read without loading the whole file."""
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                try:
                    record = json.loads(line)
                except (json.JSONDecodeError, ValueError):
                    continue
                ts = record.get("ts") if isinstance(record, dict) else None
                if isinstance(ts, (int, float)) and not isinstance(ts, bool):
                    return float(ts)
                return None
    except OSError:
        pass
    return None


def compute_about() -> dict:
    """Install and release facts for the dashboard's About tab.

    Everything here is local: no GitHub calls. The dates are best-effort
    approximations from the files install.sh and update.sh leave behind:
    the VERSION file is rewritten on every install and update, and the first
    log line marks when ctx-guard first ran on this machine.
    """
    version = None
    try:
        text = VERSION_FILE.read_text(encoding="utf-8", errors="replace").strip()
        version = text or None
    except OSError:
        pass

    installed_at = _first_logged_ts(LOG_FILE)
    if installed_at is None:
        installed_at = _file_mtime_epoch(STATE_DIR)

    now = time.time()
    about = {
        "version": version,
        "repository": REPO_URL,
        "changelog_url": REPO_URL + "/blob/main/CHANGELOG.md",
        "installed_at": installed_at,
        "last_updated": _file_mtime_epoch(VERSION_FILE),
        "state_dir": str(STATE_DIR),
        "server": {
            "started_at": SERVER_START_EPOCH,
            "uptime_seconds": round(now - SERVER_START_EPOCH, 1),
        },
        "generated_at": now,
    }
    if version:
        about["release_url"] = f"{REPO_URL}/releases/tag/{version}"
    return about


CONFIG_MODULE_PATH = Path(__file__).resolve().parent.parent / "hooks" / "ctx_guard_config.py"
CHART_LINE_KEYS = {"threshold": "idle_compact_tokens", "ceiling": "idle_compact_ceiling"}


def _load_config_module():
    """Load hooks/ctx_guard_config.py fresh, so edits to config.json are seen at once."""
    import importlib.util

    spec = importlib.util.spec_from_file_location("ctx_guard_config", CONFIG_MODULE_PATH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _user_set_value(cfg_mod, key):
    found = cfg_mod.from_env(key) or cfg_mod.from_config_json(key)
    return found[0] if found else None


def configured_thresholds() -> dict:
    """Threshold and ceiling the user set by env var or config.json.

    Calibrated and default values are left out: they are per project, so the
    values logged with each decision stay the better guide for those.
    """
    try:
        cfg_mod = _load_config_module()
        return {name: _user_set_value(cfg_mod, key) for name, key in CHART_LINE_KEYS.items()}
    except Exception:
        return {}


def apply_configured_thresholds(stats: dict) -> dict:
    """Draw the chart lines at the current settings instead of the last logged ones."""
    current = {name: value for name, value in configured_thresholds().items() if value}
    stats["thresholds"] = {**stats.get("thresholds", {}), **current}
    return stats


def live_dashboard_data(log_entries: list[dict], outcomes: list[dict]) -> dict:
    data = compute_dashboard_data(log_entries, outcomes)
    apply_configured_thresholds(data["stats"])
    apply_transcript_compactions(data["timeline"])
    saved = compaction_savings(data.pop("_sessions"), data.pop("_logged_compactions"))
    apply_compaction_totals(data["stats"], saved)
    return data


def _saved(before, after) -> int | None:
    numbers = all(isinstance(v, (int, float)) and not isinstance(v, bool) for v in (before, after))
    return int(before - after) if numbers and before > after > 0 else None


def _session_savings(short_id: str, session: dict, logged: list[dict]) -> list[int | None]:
    records = transcript_compactions(session["id"])
    if records is None:
        return [c["saved"] for c in logged if c["session_id"] == short_id]
    return [_saved(r["before"], r["after"]) for r in records if r["ts"] >= session["since"]]


def compaction_savings(sessions: dict, logged: list[dict]) -> list[int | None]:
    """One entry per compaction in the window, with what it saved (None when unknown).

    A session with a transcript counts its compact_boundary records; the hook log only fills in the rest.
    """
    found = [
        saved
        for sid, session in sessions.items()
        for saved in _session_savings(sid, session, logged)
    ]
    return found + [c["saved"] for c in logged if c["session_id"] not in sessions]


def apply_compaction_totals(stats: dict, saved: list[int | None]) -> None:
    known = [s for s in saved if s]
    stats["compaction"].update(
        total_compacted=len(saved),
        total_savings=sum(known),
        avg_savings=round(sum(known) / len(known)) if known else 0,
        max_savings=max(known, default=0),
        savings_data_points=len(known),
    )


SESSION_UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
CTX_GUARD_MATCH_SECONDS = 600


class TranscriptCompactions:
    """Compaction records of one Claude Code transcript, read incrementally.

    Transcripts grow to tens of MB, so only lines that mention compact_boundary
    are parsed, and only bytes appended since the last call are read.
    """

    def __init__(self, path: Path):
        self._path = path
        self._offset = 0
        self._found: list[dict] = []
        self._lock = threading.Lock()

    def records(self) -> list[dict]:
        with self._lock:
            try:
                self._read_new()
            except OSError:
                pass
            return self._found

    def _read_new(self) -> None:
        size = self._path.stat().st_size
        if size < self._offset:
            self._offset, self._found = 0, []
        with open(self._path, "rb") as f:
            f.seek(self._offset)
            chunk = f.read()
        complete = chunk[: chunk.rfind(b"\n") + 1]
        self._offset += len(complete)
        fresh = [r for r in map(_boundary_record, complete.splitlines()) if r]
        if fresh:
            self._found = self._found + fresh


def _boundary_record(line: bytes) -> dict | None:
    if b"compact_boundary" not in line:
        return None
    try:
        row = json.loads(line)
    except ValueError:
        return None
    if not isinstance(row, dict) or row.get("subtype") != "compact_boundary":
        return None
    meta = row.get("compactMetadata")
    end = _iso_seconds(row.get("timestamp"))
    if not isinstance(meta, dict) or end is None:
        return None
    seconds = _duration_seconds(meta.get("durationMs"))
    return {
        "ts": end - seconds,
        "before": meta.get("preTokens"),
        "after": meta.get("postTokens"),
        "trigger": meta.get("trigger"),
        "seconds": round(seconds),
    }


def _duration_seconds(duration_ms) -> float:
    """The boundary is written when the compaction ends; its start is that minus the duration."""
    return duration_ms / 1000 if isinstance(duration_ms, (int, float)) and duration_ms > 0 else 0.0


def _iso_seconds(value) -> float | None:
    try:
        return datetime.fromisoformat(str(value).replace("Z", "+00:00")).timestamp()
    except ValueError:
        return None


_transcripts: dict[str, TranscriptCompactions | None] = {}
_transcripts_lock = threading.Lock()


def _find_transcript(session_id: str) -> Path | None:
    if not SESSION_UUID.fullmatch(session_id):
        return None
    return next(iter(sorted(PROJECTS_DIR.glob(f"*/{session_id}.jsonl"))), None)


def transcript_compactions(session_id: str) -> list[dict] | None:
    """Exact compactions from the session's transcript; None when it cannot be found."""
    with _transcripts_lock:
        if _transcripts.get(session_id) is None:
            path = _find_transcript(session_id)
            _transcripts[session_id] = TranscriptCompactions(path) if path else None
        reader = _transcripts[session_id]
    return reader.records() if reader else None


def _who_compacted(record: dict, sends: list[float]) -> str:
    """auto = Claude Code near its limit; ctx-guard when one of its sends is close by; else the user."""
    if record["trigger"] == "auto":
        return "auto"
    near = any(abs(record["ts"] - ts) <= CTX_GUARD_MATCH_SECONDS for ts in sends)
    return "ctx-guard" if near else "manual"


def _session_markers(
    short_id: str, records: list[dict], sends: list[float], since: float
) -> list[dict]:
    return [
        {**r, "session_id": short_id, "by": _who_compacted(r, sends)}
        for r in records
        if r["ts"] >= since and isinstance(r["before"], (int, float))
    ]


def _logged_not_in_transcript(own: list[dict], exact: list[dict]) -> list[dict]:
    """A ctx-guard compaction already logged whose boundary line has not reached the transcript yet."""
    return [
        m
        for m in own
        if m.get("by") == "ctx-guard"
        and not any(abs(m["ts"] - e["ts"]) <= CTX_GUARD_MATCH_SECONDS for e in exact)
    ]


def apply_transcript_compactions(timeline: dict) -> None:
    """Swap logged markers for the transcript's exact ones in every session that has a transcript."""
    logged = timeline.get("compaction_markers", [])
    merged = []
    for short_id, full_id in timeline.get("session_ids", {}).items():
        own = [m for m in logged if m["session_id"] == short_id]
        records = transcript_compactions(full_id)
        if records is None:
            merged.extend(own)
            continue
        points = timeline["session_trajectories"].get(short_id) or [{"ts": 0}]
        sends = [m["ts"] for m in own if m.get("by") == "ctx-guard"]
        exact = _session_markers(short_id, records, sends, points[0]["ts"])
        merged.extend(exact + _logged_not_in_transcript(own, exact))
    timeline["compaction_markers"] = sorted(merged, key=lambda m: m["ts"])


def compute_timeline(log_entries: list[dict], outcomes: list[dict]) -> dict:
    """Compute time-series data for charts."""
    return compute_dashboard_data(log_entries, outcomes)["timeline"]


# ── HTTP handler ─────────────────────────────────────────────────────────────

# Security headers applied to every response
SECURITY_HEADERS = {
    "X-Content-Type-Options": "nosniff",
    "X-Frame-Options": "DENY",
    "Referrer-Policy": "no-referrer",
    "Content-Security-Policy": (
        "default-src 'self'; "
        "script-src 'self' https://cdn.jsdelivr.net; "
        "style-src 'self' 'unsafe-inline'; "
        "img-src 'self' data:; "
        "connect-src 'self'; "
        "frame-ancestors 'none'"
    ),
}


def _is_number(value) -> bool:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return False
    try:
        return math.isfinite(value)
    except OverflowError:
        return False


def _is_number_or_other(value) -> bool:
    return not isinstance(value, (int, float)) or _is_number(value)


def _reject_json_constant(name: str):
    raise ValueError(f"{name} is not allowed")


def _cast_config_value(key: str, raw_value, cfg_mod):
    try:
        return cfg_mod.TYPES[key](raw_value) if key in cfg_mod.TYPES else raw_value
    except (ValueError, TypeError, OverflowError):
        return None


def _validate_config_value(key: str, raw_value, cfg_mod):
    """Return (value, error) for one config key; exactly one is None."""
    if key not in cfg_mod.TUNING_KEYS:
        return None, f"Unknown config key: {key}"
    if cfg_mod.TYPES.get(key) in (int, float) and not _is_number(raw_value):
        return None, f"{key}: expected number, got {type(raw_value).__name__}"
    value = _cast_config_value(key, raw_value, cfg_mod)
    if value is None or not _is_number_or_other(value):
        return None, f"{key}: invalid value"
    bounds = cfg_mod.VALIDATION.get(key, {})
    if bounds.get("min") is not None and value < bounds["min"]:
        return None, f"{key}: {value} below minimum {bounds['min']}"
    if bounds.get("max") is not None and value > bounds["max"]:
        return None, f"{key}: {value} above maximum {bounds['max']}"
    return value, None


def _validate_config_updates(data: dict, cfg_mod):
    validated: dict = {}
    errors: list[str] = []
    for key, raw_value in data.items():
        value, error = _validate_config_value(key, raw_value, cfg_mod)
        if error:
            errors.append(error)
        else:
            validated[key] = value
    return validated, errors


class QuietHTTPServer(ThreadingHTTPServer):
    """HTTPServer that suppresses ConnectionResetError tracebacks from SSE reconnects."""

    allow_reuse_address = True

    def server_bind(self):
        """Bind without HTTPServer's reverse DNS lookup of the host, which can stall start-up for a long time."""
        socketserver.TCPServer.server_bind(self)
        host, port = self.server_address[:2]
        self.server_name = host
        self.server_port = port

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
        {
            "/",
            "/index.html",
            "/main.js",
            "/dist/main.js",
            "/vendor/chart.umd.js",
            "/api/stats",
            "/api/timeline",
            "/api/live",
            "/api/config",
            "/api/health",
            "/api/info",
            "/api/about",
        }
    )

    def _allowed_hosts(self) -> frozenset:
        port = self.server.server_address[1]
        return frozenset({f"127.0.0.1:{port}", f"localhost:{port}"})

    def _allowed_origins(self) -> frozenset:
        port = self.server.server_address[1]
        return frozenset({f"http://127.0.0.1:{port}", f"http://localhost:{port}"})

    def _host_is_local(self) -> bool:
        return self.headers.get("Host", "").lower() in self._allowed_hosts()

    def _origin_is_local(self) -> bool:
        origin = self.headers.get("Origin")
        return origin is None or origin.lower() in self._allowed_origins()

    def _cors_origin(self) -> str:
        origin = self.headers.get("Origin", "")
        return origin if origin.lower() in self._allowed_origins() else ""

    def _send_cors_header(self):
        origin = self._cors_origin()
        if origin:
            self.send_header("Access-Control-Allow-Origin", origin)

    def _content_type_is_json(self) -> bool:
        media_type = self.headers.get("Content-Type", "").split(";")[0].strip().lower()
        return media_type == "application/json"

    def _read_json_body(self):
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            self._send_error(400, "Invalid Content-Length")
            return None
        if length <= 0:
            self._send_error(400, "Empty request body")
            return None
        if length > MAX_BODY_BYTES:
            self._send_error(413, "Request body too large")
            return None
        try:
            return json.loads(
                self.rfile.read(length).decode(), parse_constant=_reject_json_constant
            )
        except ValueError as e:
            self._send_error(400, f"Invalid JSON: {e}")
            return None

    def do_GET(self):
        parts = urlsplit(self.path)
        path = parts.path
        days = parse_days(parts.query)

        if not self._host_is_local():
            self._send_error(403, "Forbidden host")
            return

        if path not in self.ALLOWED_PATHS:
            self._send_error(404, "Not found")
            return

        if path in ("/", "/index.html"):
            self._serve_dashboard()
        elif path in ("/main.js", "/dist/main.js"):
            self._serve_static("main.js", "application/javascript; charset=utf-8")
        elif path == "/vendor/chart.umd.js":
            self._serve_static(
                "chart.umd.js",
                "application/javascript; charset=utf-8",
                base=DASHBOARD_HTML.parent / "vendor",
            )
        elif path == "/api/stats":
            self._serve_json(live_dashboard_data(*load_window(days))["stats"])
        elif path == "/api/timeline":
            self._serve_json(live_dashboard_data(*load_window(days))["timeline"])
        elif path == "/api/config":
            self._serve_config_get()
        elif path == "/api/health":
            self._serve_json({"status": "ok", "server": "ctx-guard-dashboard"})
        elif path == "/api/info":
            self._serve_json(info_payload(self.server.server_address[1]))
        elif path == "/api/about":
            self._serve_json(compute_about())
        elif path == "/api/live":
            self._serve_sse(days)

    def do_POST(self):
        path = self.path.split("?")[0]
        if not (self._host_is_local() and self._origin_is_local()):
            self._send_error(403, "Forbidden origin")
            return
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

    def _serve_static(self, filename: str, content_type: str, base=None):
        """Serve a static file from the dashboard dist directory with security headers."""
        resolved = _validate_path((base or DASHBOARD_DIST) / filename, base or DASHBOARD_DIST)
        if resolved is None:
            self._send_error(404, f"{filename} not found")
            return
        try:
            content = resolved.read_bytes()
        except OSError as e:
            self._send_error(500, f"Failed to read {filename}: {e}")
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(content)))
        self.send_header("Cache-Control", "no-cache")
        self._add_security_headers()
        self.end_headers()
        self.wfile.write(content)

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
        self._send_cors_header()
        self.send_header("Content-Length", str(len(content)))
        self.send_header("Cache-Control", "no-store")
        self._add_security_headers()
        self.end_headers()
        self.wfile.write(content)

    def _serve_sse(self, days: int = 0):
        """Stream live updates via Server-Sent Events.

        Reads through the shared incremental cache, so a tick parses only appended lines.
        Checks _shutdown_event each iteration so connections close promptly
        when the server receives SIGTERM/SIGINT.
        """
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self.send_header("Cache-Control", "no-cache, no-store")
        self._send_cors_header()
        self.send_header("Connection", "keep-alive")
        self.send_header("X-Accel-Buffering", "no")  # nginx proxy compat
        self._add_security_headers()
        self.end_headers()

        try:
            while not _shutdown_event.is_set():
                payload = json.dumps(live_dashboard_data(*load_window(days)), default=str)
                self.wfile.write(f"data: {payload}\n\n".encode())
                self.wfile.flush()
                _shutdown_event.wait(timeout=SSE_INTERVAL)
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass

    def _serve_config_get(self):
        """Return current config values with source labels, defaults, validation bounds, and presets."""
        try:
            cfg_mod = _load_config_module()
        except Exception as e:
            self._send_error(500, f"Failed to load config module: {e}")
            return

        resolved = cfg_mod.resolve_all()
        result = {}
        for key in cfg_mod.TUNING_KEYS:
            value, source = resolved[key]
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
        if not self._content_type_is_json():
            self._send_error(415, "Content-Type must be application/json")
            return
        data = self._read_json_body()
        if data is None:
            return

        if not isinstance(data, dict):
            self._send_error(400, "Request body must be a JSON object")
            return

        try:
            cfg_mod = _load_config_module()
        except Exception as e:
            self._send_error(500, f"Failed to load config module: {e}")
            return

        validated, errors = _validate_config_updates(data, cfg_mod)

        if errors:
            self._send_error(400, "; ".join(errors))
            return

        try:
            cfg_mod.update_config(validated)
        except Exception as e:
            self._send_error(500, f"Failed to write config: {e}")
            return

        self._serve_json({"status": "ok", "updated": list(validated.keys())})

    def log_message(self, format, *args):
        """Suppress default stderr logging for cleaner output."""
        pass


def _note_last_ts(stat: dict, ts) -> None:
    """Keep the newest numeric timestamp seen for a hook."""
    if not isinstance(ts, (int, float)):
        return
    known = stat["last_ts"]
    if known is None or ts > known:
        stat["last_ts"] = ts


def installed_version() -> str:
    """First line of ~/.claude/scripts/VERSION, the file the installer writes."""
    try:
        data = (Path.home() / ".claude" / "scripts" / "VERSION").read_bytes()
    except OSError:
        return UNKNOWN_VERSION
    first_line = data.decode("utf-8", errors="replace").split("\n", 1)[0]
    return first_line.strip(VERSION_EDGE) or UNKNOWN_VERSION


def _display_path(path: Path) -> str:
    """The path with the home folder shown as ~."""
    try:
        return "~/" + path.relative_to(Path.home()).as_posix()
    except ValueError:
        return str(path)


def _file_entry(name: str, path: Path) -> dict:
    """Name, shown path, size and mtime of one data file; nulls when it is missing."""
    entry = {"name": name, "path": _display_path(path), "bytes": None, "mtime": None}
    try:
        info = path.stat()
    except OSError:
        return entry
    entry["bytes"] = info.st_size
    entry["mtime"] = info.st_mtime
    return entry


def info_payload(port: int) -> dict:
    """The /api/info answer: server identity, version, uptime and the data files it reads."""
    return {
        "server": "python",
        "version": installed_version(),
        "started_at": STARTED_AT,
        "uptime_s": time.time() - STARTED_AT,
        "port": port,
        "pid": os.getpid(),
        "files": [
            _file_entry("log.jsonl", LOG_FILE),
            _file_entry("session-outcomes.jsonl", OUTCOMES_FILE),
            _file_entry("config.json", STATE_DIR / "config.json"),
        ],
    }


def request_shutdown(server: HTTPServer) -> None:
    """Stop serve_forever() from a helper thread; calling shutdown() on its own thread deadlocks."""
    _shutdown_event.set()
    threading.Thread(target=server.shutdown, daemon=True).start()


# ── Port-conflict recovery ────────────────────────────────────────────────────

HEALTH_PATH = "/api/health"
PROBE_TIMEOUT_SECONDS = 2


def probe_dashboard(port: int) -> bool:
    """True when a ctx-guard dashboard server answers on the port.

    Any error (nothing listening, non-JSON, foreign server) means False.
    """
    try:
        with urllib.request.urlopen(
            f"http://127.0.0.1:{port}{HEALTH_PATH}", timeout=PROBE_TIMEOUT_SECONDS
        ) as resp:
            data = json.loads(resp.read())
        return isinstance(data, dict) and data.get("server") == "ctx-guard-dashboard"
    except Exception:
        return False


def _port_owner_pid(port: int) -> int | None:
    """PID listening on the port, per lsof; None when it cannot be determined."""
    try:
        out = subprocess.run(
            ["lsof", "-nP", f"-tiTCP:{port}", "-sTCP:LISTEN"],
            capture_output=True,
            text=True,
            timeout=3,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    first = out.stdout.splitlines()[0].strip() if out.stdout.strip() else ""
    return int(first) if first.isdigit() else None


def _read_pid_file() -> int | None:
    try:
        raw = PID_FILE.read_text().strip()
    except OSError:
        return None
    return int(raw) if raw.isdigit() else None


def _write_pid_file(pid: int) -> None:
    try:
        PID_FILE.write_text(str(pid))
    except OSError:
        pass


def _remove_pid_file(expected_pid: int) -> None:
    """Remove the PID file only when it still holds our PID."""
    try:
        if PID_FILE.read_text().strip() == str(expected_pid):
            PID_FILE.unlink()
    except OSError:
        pass


def _pid_gone(pid: int) -> bool:
    """True when `pid` no longer runs. A terminated child stays a zombie
    until reaped, so `os.kill(pid, 0)` alone never reports it gone."""
    try:
        reaped, _ = os.waitpid(pid, os.WNOHANG)
    except ChildProcessError:
        pass  # not our child; fall through to the existence probe
    except OSError:
        return True
    else:
        return reaped == pid
    try:
        os.kill(pid, 0)
    except OSError:
        return True
    return False


def _terminate_pid(pid: int) -> bool:
    """SIGTERM, then SIGKILL after 3s; True when the process is gone."""
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        return True  # already gone
    for _ in range(30):
        time.sleep(0.1)
        if _pid_gone(pid):
            return True
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        return True
    for _ in range(10):
        time.sleep(0.1)
        if _pid_gone(pid):
            return True
    return False


def recover_port(port: int) -> bool:
    """Try to free `port` from a process that should not hold it.

    Returns True when the follow-up bind is worth retrying. A healthy ctx-guard
    dashboard on the port is reused, never killed.
    """
    if probe_dashboard(port):
        print(f"Note: another ctx-guard dashboard is already serving on port {port}.")
        return False
    pid = _port_owner_pid(port)
    if pid is None:
        # Owner unknown; let the bind itself decide (succeeds or fails clearly).
        return True
    recorded = _read_pid_file()
    if recorded is not None and recorded != pid:
        print(f"Note: port {port} is held by PID {pid}, not the recorded {recorded}.")
    if not _terminate_pid(pid):
        print(f"Error: could not terminate PID {pid} holding port {port}.")
        return False
    time.sleep(0.2)
    return True


def _make_server(port: int, recover: bool = True) -> QuietHTTPServer | None:
    """Bind `port`, reclaiming it from a stale dashboard server when needed."""
    owner: int | None = None
    for attempt in range(2):
        try:
            return QuietHTTPServer(("127.0.0.1", port), DashboardHandler)
        except OSError as e:
            if e.errno != errno.EADDRINUSE:
                raise
            if recover and attempt == 0 and recover_port(port):
                continue
            owner = _port_owner_pid(port) or owner
            break
    hint = f" (owner PID {owner})" if owner else ""
    print(
        f"Error: port {port} is already in use{hint} and could not be reclaimed."
        f" If it is a stale dashboard server, run: kill {owner or '<PID>'}"
        " — or start with --port <other>.",
        file=sys.stderr,
    )
    return None


def main(argv=None):
    parser = argparse.ArgumentParser(description="ctx-guard dashboard server")
    parser.add_argument(
        "--port",
        type=int,
        default=DEFAULT_PORT,
        help=f"Port to listen on (default: {DEFAULT_PORT})",
    )
    parser.add_argument(
        "--no-recover",
        action="store_true",
        help="never terminate another process holding the port",
    )
    args = parser.parse_args(argv)

    if not MIN_PORT <= args.port <= MAX_PORT:
        print(f"Error: port must be between {MIN_PORT} and {MAX_PORT}", file=sys.stderr)
        sys.exit(1)

    server = _make_server(args.port, recover=not args.no_recover)
    if server is None:
        sys.exit(2)

    def shutdown_handler(signum, frame):
        print("\nShutting down...")
        request_shutdown(server)

    signal.signal(signal.SIGTERM, shutdown_handler)
    signal.signal(signal.SIGINT, shutdown_handler)
    _write_pid_file(os.getpid())

    print(f"Dashboard: http://127.0.0.1:{args.port}")
    print(f"API:       http://127.0.0.1:{args.port}/api/stats")
    print(f"SSE:       http://127.0.0.1:{args.port}/api/live")
    print("Press Ctrl+C to stop")

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        _remove_pid_file(os.getpid())
        print("Server stopped.")


if __name__ == "__main__":
    main()
