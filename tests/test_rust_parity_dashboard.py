"""Runs dashboard/server.py and the ctx-guard-dashboard binary side by side and compares answers.

Both servers start on free ports against the same temp HOME, the same copy of the dashboard
files, the same working folder, TZ and environment. Every request is sent as raw bytes to each
port in turn; the status line, every header and the body must match byte for byte. Only the Date
and Server headers, the port number and the generated_at stamp are masked. A request Python
answers by dropping the connection (an exception in its handler) must be dropped by Rust too.
POST /api/config runs once per side from the same config.json, and the files they leave are
compared. A seeded fuzz pass writes random log and outcome files and compares /api/stats and
/api/timeline for each.

The port follows Python 3.13, so the tests run only there. Accepted gaps, not compared:

* Lines in UTF-16 or UTF-32 are skipped by Rust; Python decodes them.
* A NaN ts, or a mix of number and text ts values among compaction events, sorts in an order
  close to but not always the same as Python's list.sort.
* Real characters from U+10F800 to U+10FFFF stand in for lone surrogates in Rust, so data that
  holds those exact characters is written back as surrogate escapes.
* int() of a Content-Length or an environment value with non-ASCII digits, and float() of an
  environment value with non-ASCII digits, fail in Rust and work in Python.
* Error messages that name a temp file (mkstemp) differ in the random part of the name.
* hooks/ctx_guard_config.py is not run: Rust only checks that it can be read, and follows the
  file as shipped. A user-edited copy is not followed.
* With no arguments the binary prints the stats once and exits (the install smoke test runs it
  that way); Python would start a server on port 8765.
* The Server header names the binary, tracebacks are not printed, a failed bind prints one line,
  and argument errors name ctx-guard-dashboard instead of server.py.
* A bracketed host in an absolute URL is checked by Rust's IPv6 parser, which may differ from
  Python's ipaddress module on exotic forms.
* Duplicate outcome timestamps are deduplicated through a Python set; the order Python iterates
  that set in is not followed for floats that compare equal to ints.
"""

import http.server
import inspect
import json
import os
import random
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from rust_parity import (
    ON_WINDOWS,
    ROOT,
    binary_path,
    same_line_ends,
    skip_on_windows,
    skip_without,
    windows_env,
)

BINARY = "ctx-guard-dashboard"
FUZZ_CASES = 100
FUZZ_SEED = 20261215
SESSION = "0123abcd-0000-1111-2222-333344445555"
OTHER_SESSION = "fedcba98-7654-3210-0000-aaaabbbbcccc"
SAFE_AGES = (5, 40, 120, 600, 1000, 2600, 5000, 9000, 20000, 50000, 200000, 900000, 5000000)
ON_PY313 = sys.version_info[:2] == (3, 13)
READ_TIMEOUT = 15


def free_port():
    """A port nothing listens on right now."""
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def read_back(stream):
    """Everything written to a temp file stream so far."""
    stream.seek(0)
    return stream.read()


def wait_for_port(port, process):
    """Block until the server accepts connections, or fail if it died."""
    deadline = time.time() + 15
    while time.time() < deadline:
        if process.poll() is not None:
            raise AssertionError(f"server on {port} exited: {read_back(process.errors)}")
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return
        except OSError:
            time.sleep(0.05)
    raise AssertionError(f"server on {port} never listened")


def write_jsonl(path, records):
    """Replace a JSONL file in one step, so each server sees a new file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    lines = [r if isinstance(r, (str, bytes)) else json.dumps(r) for r in records]
    data = b"".join((line if isinstance(line, bytes) else line.encode()) + b"\n" for line in lines)
    replace_bytes(path, data)


def replace_bytes(path, data):
    """Swap in new file contents through a rename, as a fresh file."""
    staged = path.with_suffix(".staged")
    staged.write_bytes(data)
    os.replace(staged, path)


class Layout:
    """A temp HOME plus a copy of the installed scripts layout: dashboard/ next to hooks/."""

    def __init__(self, root):
        self.root = Path(root)
        self.home = self.root / "home"
        self.state = self.home / ".claude" / "context-guard"
        self.projects = self.home / ".claude" / "projects"
        self.scripts = self.root / "scripts"
        self.dashboard = self.scripts / "dashboard"
        self.module = self.scripts / "hooks" / "ctx_guard_config.py"
        self.work = self.root / "work"
        self.build()

    def build(self):
        """Copy the server, its page, the bundle and the config module into place."""
        (self.dashboard / "dist").mkdir(parents=True)
        self.module.parent.mkdir(parents=True)
        self.state.mkdir(parents=True)
        self.work.mkdir()
        shutil.copy(ROOT / "dashboard" / "server.py", self.dashboard / "server.py")
        shutil.copy(ROOT / "dashboard" / "index.html", self.dashboard / "index.html")
        bundle = ROOT / "dashboard" / "dist" / "main.js"
        if bundle.exists():
            shutil.copy(bundle, self.dashboard / "dist" / "main.js")
        else:
            (self.dashboard / "dist" / "main.js").write_text(
                "console.log('dashboard');\n", encoding="utf-8", newline="\n"
            )
        shutil.copy(ROOT / "hooks" / "ctx_guard_config.py", self.module)

    @property
    def cwd_key(self):
        return os.path.realpath(self.work)


class Pair:
    """The Python server and the Rust binary, running on the same layout."""

    def __init__(self, layout, extra_env=None):
        self.layout = layout
        env = {
            "HOME": str(layout.home),
            "PATH": "/usr/bin:/bin",
            **windows_env(layout.home),
            "TZ": "America/New_York",
            "LANG": "en_US.UTF-8",
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        env.update(extra_env or {})
        self.python_port = free_port()
        self.rust_port = free_port()
        self.python = self.start(
            [sys.executable, str(layout.dashboard / "server.py"), "--port", str(self.python_port)],
            env,
        )
        self.rust = self.start(
            [
                str(binary_path(BINARY)),
                "--dir",
                str(layout.dashboard),
                "--port",
                str(self.rust_port),
            ],
            env,
        )
        wait_for_port(self.python_port, self.python)
        wait_for_port(self.rust_port, self.rust)

    def start(self, command, env):
        """Output goes to temp files: a full pipe would block a server that logs a traceback."""
        output, errors = tempfile.TemporaryFile("w+"), tempfile.TemporaryFile("w+")
        process = subprocess.Popen(
            command, cwd=self.layout.work, env=env, stdout=output, stderr=errors
        )
        process.output, process.errors = output, errors
        return process

    def stop(self):
        """SIGTERM both and return (exit code, stdout) for each."""
        results = []
        for process in (self.python, self.rust):
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
            try:
                process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            results.append((process.returncode, read_back(process.output)))
            process.output.close()
            process.errors.close()
        return results


def exchange(port, raw, read_event=False):
    """Send raw bytes, half-close, and read the answer until the server closes."""
    raw = raw.replace(b"{port}", str(port).encode())
    chunks = []
    with socket.create_connection(("127.0.0.1", port), timeout=READ_TIMEOUT) as conn:
        if raw:
            conn.sendall(raw)
        if not read_event:
            conn.shutdown(socket.SHUT_WR)
        try:
            while True:
                chunk = conn.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
                if read_event and b"\n\n" in b"".join(chunks).split(b"\r\n\r\n", 1)[-1]:
                    break
        except ConnectionResetError:
            chunks.append(b"<reset>")
    return b"".join(chunks)


def masked(answer, *ports):
    """The answer with the ports, Date, Server and generated_at stamps masked.

    Both ports are masked in both answers: a fixture value (a token count)
    can coincide with one server's port, and masking only that server's port
    would rewrite the value on one side only.
    """
    text = answer
    for port in ports:
        text = re.sub(rb"(?<![0-9.])" + str(port).encode() + rb"(?![0-9])", b"<PORT>", text)
    lines = []
    head, sep, body = text.partition(b"\r\n\r\n")
    if not text.startswith(b"HTTP/"):
        head, sep, body = b"", b"", text
    for line in head.split(b"\r\n"):
        if line.startswith(b"Date: "):
            line = b"Date: <DATE>"
        elif line.startswith(b"Server: "):
            line = b"Server: <SERVER>"
        lines.append(line)
    body = mask_generated_at(body)
    return b"\r\n".join(lines) + sep + body if head else body


def mask_generated_at(body):
    """generated_at holds the time of the request; everything else must match."""
    marker = b'"generated_at": "'
    out = b""
    while marker in body:
        before, _, rest = body.partition(marker)
        _, _, rest = rest.partition(b'"')
        out += before + marker + b"<NOW>" + b'"'
        body = rest
    return out + body


def build_recall_entries(now):
    """Recall hook rows, valid and malformed, for the recall summary."""
    base = {"ts": now - 30, "hook": "recall"}
    return [
        {**base, "event": "recall_index", "session_id": SESSION, "chunks": 42, "spills": 3},
        {**base, "event": "recall_index", "chunks": "many"},
        {**base, "event": "recall_index", "chunks": True},
        {**base, "event": "recall_inject", "session_id": SESSION, "chars": 5120, "snippets": 2},
        {**base, "event": "recall_inject", "session_id": OTHER_SESSION, "chars": 7},
        {**base, "event": "recall_inject", "session_id": 12, "chars": 2.5},
        {**base, "event": "recall_inject", "session_id": "", "chars": -4},
        {**base, "event": "recall_inject", "chars": 10**30},
        {**base, "event": "recall_miss", "session_id": SESSION},
        {**base, "event": "recall_miss"},
        {**base, "event": "recall_error", "session_id": SESSION, "stage": "index"},
        {**base, "event": "recall_error"},
        {**base, "event": 5},
        {**base, "event": "recall_other"},
        {"ts": now - 20, "hook": "recall"},
        {"ts": now - 20, "hook": 7, "event": "recall_miss"},
    ]


def build_log(now):
    """A log with every result the dashboard counts, plus lines it must skip."""
    entries = []
    results = (
        "sent",
        "compact-confirmed",
        "skipped-cache",
        "skipped-tokens",
        "activity-during-wait",
        "queued",
        "error",
        "worker-error",
        "allowed",
    )
    for index, result in enumerate(results * 3):
        entry = {
            "ts": now - SAFE_AGES[index % len(SAFE_AGES)] - index,
            "hook": ("idle-compact", "context-guard", "ctxwarn")[index % 3],
            "result": result,
        }
        if result == "skipped-cache":
            entry["cache_ratio"] = 0.5 + index / 100
        if "error" in result:
            entry["error"] = f"boom {index} é中"
        entries.append(entry)
    entries.extend(build_recall_entries(now))
    entries.extend(
        [
            "not json",
            '{"hook": "\\ud800lone", "result": "sent"}',
            b"\xff\xfe broken bytes",
            "",
            "   ",
        ]
    )
    return entries


def build_outcomes(now):
    """Outcomes for one live session with a transcript, one without, and an old one."""
    outcomes = []
    for index, age in enumerate((9000, 5000, 2600, 1000, 600, 120, 40)):
        outcomes.append(
            {
                "ts": now - age,
                "tokens": 30000 + index * 15000,
                "session_id": SESSION,
                "cwd": "/Users/x/projects/alpha",
                "threshold": 60000,
                "ceiling": 120000,
                "compacted": index == 4,
                "post_tokens": 20000 if index == 4 else None,
            }
        )
    for index, age in enumerate((5000, 2600, 1000, 40)):
        outcomes.append(
            {
                "ts": now - age,
                "tokens": 90000 - index * 25000 if index < 2 else 70000 + index,
                "session_id": OTHER_SESSION,
                "cwd": "/Users/x/projects/béta/",
            }
        )
    outcomes.append({"ts": now - 900000, "tokens": 50000, "session_id": "old-session-id-1"})
    outcomes.append({"ts": "text", "tokens": 1})
    outcomes.append({"ts": now - 50, "tokens": 0})
    return outcomes


def iso(ts):
    """A UTC ISO time with a Z, as Claude Code writes it."""
    stamp = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(ts))
    return f"{stamp}.{int(ts * 1000) % 1000:03d}Z"


def build_transcript(now):
    """Transcript lines with compact boundaries in every shape the reader meets."""
    boundary = {
        "type": "system",
        "subtype": "compact_boundary",
        "timestamp": iso(now - 580),
        "compactMetadata": {
            "trigger": "manual",
            "preTokens": 90000,
            "postTokens": 20000,
            "durationMs": 12000,
        },
    }
    auto = dict(boundary, timestamp=iso(now - 100))
    auto["compactMetadata"] = dict(boundary["compactMetadata"], trigger="auto", durationMs=True)
    return [
        {"type": "user", "message": "hello"},
        boundary,
        auto,
        {"subtype": "compact_boundary", "timestamp": "nonsense", "compactMetadata": {}},
        {"subtype": "compact_boundary", "timestamp": iso(now - 300), "compactMetadata": []},
        "compact_boundary but not json",
        {
            "subtype": "compact_boundary",
            "timestamp": iso(now - 200).replace("Z", "+05:30"),
            "compactMetadata": {"preTokens": "many", "postTokens": 1},
        },
    ]


def write_fixtures(layout):
    """The shared log, outcomes, calibrated thresholds and transcript."""
    now = time.time()
    write_jsonl(layout.state / "log.jsonl", build_log(now))
    write_jsonl(layout.state / "session-outcomes.jsonl", build_outcomes(now))
    write_jsonl(
        layout.projects / "-Users-x-projects-alpha" / f"{SESSION}.jsonl", build_transcript(now)
    )
    calibrated = {layout.cwd_key: {"compact_threshold": 5000.9, "ceiling": 10**30}}
    (layout.state / "calibrated_thresholds.json").write_text(
        json.dumps(calibrated), encoding="utf-8", newline="\n"
    )


CRASHING_LOG_LINES = (
    '{"ts": 1e400, "hook": "x", "result": "y"}',
    '{"ts": 12345678901234567890123, "hook": "big"}',
    '{"hook": "nested", "result": {"a": [1, {"b": null}]}}',
)


UNUSABLE_ROWS = (
    '{"ts": NaN, "hook": "x", "result": "y"}',
    '{"ts": -5, "hook": "x", "result": "y"}',
    '{"ts": 1797984946669, "hook": "x", "result": "y"}',
    '{"ts": <NOW>, "hook": ["x"], "result": "y"}',
    '{"ts": <NOW>, "hook": "x", "result": {"a": 1}}',
    '{"ts": <NOW>, "session_id": ["a"], "tokens": 5}',
)


NON_OBJECT_LINES = ("null", '"s"', "[1, 2]", "5", "true")


def get(path, extra=b""):
    return b"GET " + path + b" HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n" + extra + b"\r\n"


def post(body, headers=b"Content-Type: application/json\r\n", path=b"/api/config"):
    length = b"Content-Length: " + str(len(body)).encode() + b"\r\n"
    return (
        b"POST "
        + path
        + b" HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
        + headers
        + length
        + b"\r\n"
        + body
    )


GET_CASES = {
    "root": get(b"/"),
    "index": get(b"/index.html"),
    "main js": get(b"/main.js"),
    "dist main js": get(b"/dist/main.js"),
    "stats": get(b"/api/stats"),
    "timeline": get(b"/api/timeline"),
    "config": get(b"/api/config"),
    "stats one day": get(b"/api/stats?days=1"),
    "timeline seven days": get(b"/api/timeline?days=7"),
    "days encoded": get(b"/api/stats?d%61ys=%31"),
    "days not a number": get(b"/api/stats?days=abc"),
    "days negative": get(b"/api/stats?days=-1"),
    "days huge": get(b"/api/stats?days=99999999999999999999"),
    "days too many digits": get(b"/api/stats?days=" + b"1" * 4301),
    "days twice": get(b"/api/stats?days=&days=2&days=9"),
    "fragment": get(b"/api/stats#days=1"),
    "absolute url": get(b"http://elsewhere/api/stats"),
    "double slash": get(b"//api/stats"),
    "unbalanced bracket": get(b"//[::1/api/stats"),
    "bracketed ipv4": get(b"//[1.2.3.4]/api/stats"),
    "bracketed ipv6": get(b"//[::1]/api/stats"),
    "unknown path": get(b"/nope"),
    "traversal": get(b"/../../etc/passwd"),
    "encoded traversal": get(b"/%2e%2e/%2e%2e/etc/passwd"),
    "dist traversal": get(b"/dist/../index.html"),
    "unicode path": get("/é".encode("utf-8")),
    "no host": b"GET /api/stats HTTP/1.1\r\n\r\n",
    "foreign host": b"GET /api/stats HTTP/1.1\r\nHost: evil.example\r\n\r\n",
    "upper host": b"GET /api/stats HTTP/1.1\r\nHost: LOCALHOST:{port}\r\n\r\n",
    "second host ignored": b"GET / HTTP/1.1\r\nHost: evil\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "folded host": b"GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n extra\r\n\r\n",
    "host after bad line": b"GET / HTTP/1.1\r\nbad line\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "local origin": get(b"/api/stats", b"Origin: http://LocalHost:{port}\r\n"),
    "foreign origin": get(b"/api/config", b"Origin: http://evil.example\r\n"),
    "latin1 header": get(b"/", b"X-Name: caf\xe9\r\n"),
    "simple request": b"GET /api/config\r\n",
    "simple post": b"POST /api/config\r\n",
    "one word": b"GET\r\n",
    "blank line": b"\r\n",
    "spaces only": b"   \r\n",
    "nothing": b"",
    "four words": b"GET / HTTP/1.1 extra\r\n",
    "bad version": b"GET / HTTP/x.y\r\n",
    "version letters": b"GET / FTP/1.0\r\n",
    "version too new": b"GET / HTTP/2.0\r\n",
    "version long": b"GET / HTTP/1.00000000000\r\n",
    "odd whitespace": b"GET\x1c/api/config\x0bHTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "head": b"HEAD / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "put": b"PUT / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "lowercase get": b"get / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "quote in method": b"GE'T / HTTP/1.1\r\n\r\n",
    "uri too long": b"G" * 65537,
    "header too long": b"GET / HTTP/1.1\r\nX: " + b"a" * 65534,
    "too many headers": b"GET / HTTP/1.1\r\n" + b"X-A: 1\r\n" * 100,
    "many headers fine": b"GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
    + b"X-A: 1\r\n" * 98
    + b"\r\n",
    "host hidden after vertical tab": b"GET /api/config HTTP/1.1\r\nX: a\x0bHost: 127.0.0.1:{port}\r\n\r\n",
    "host hidden after form feed": b"GET /api/config HTTP/1.1\r\nX: a\x0cHost: 127.0.0.1:{port}\r\n\r\n",
    "host hidden after next line": b"GET /api/config HTTP/1.1\r\nX: a\x85Host: 127.0.0.1:{port}\r\n\r\n",
    "host hidden after group separator": b"GET /api/config HTTP/1.1\r\nX: a\x1dHost: 127.0.0.1:{port}\r\n\r\n",
}

POST_CASES = {
    "update tokens": post(b'{"idle_compact_tokens": 70000}'),
    "update all": post(
        b'{"idle_compact_tokens": 50000.9, "idle_compact_ceiling": 200000, '
        b'"idle_compact_cache_ratio": 1, "idle_compact_wait": 60}'
    ),
    "duplicate keys": post(b'{"idle_compact_wait": 50, "idle_compact_wait": 70}'),
    "empty object": post(b"{}"),
    "unknown key": post(b'{"nope": 1, "idle_compact_wait": "x"}'),
    "lone surrogate key": post(b'{"\\ud800": 1}'),
    "below minimum": post(b'{"idle_compact_tokens": 5, "idle_compact_cache_ratio": -0.5}'),
    "above maximum": post(b'{"idle_compact_ceiling": 1e9, "idle_compact_cache_ratio": 1.5}'),
    "wrong types": post(
        b'{"idle_compact_tokens": true, "idle_compact_ceiling": null, '
        b'"idle_compact_wait": [1], "idle_compact_cache_ratio": {}}'
    ),
    "huge int": post(b'{"idle_compact_wait": ' + b"9" * 400 + b"}"),
    "infinite": post(b'{"idle_compact_wait": 1e400}'),
    "nan": post(b'{"idle_compact_wait": NaN}'),
    "negative infinity": post(b'{"idle_compact_wait": -Infinity}'),
    "too many digits": post(b'{"idle_compact_wait": ' + b"1" * 4301 + b"}"),
    "not an object": post(b"[1, 2]"),
    "invalid json": post(b'{"idle_compact_wait": }'),
    "trailing comma": post(b'{"idle_compact_wait": 60,}'),
    "bom": post(b"\xef\xbb\xbf{}"),
    "bad utf8": post(b'{"a": "\xff"}'),
    "cut utf8": post(b'{"a": "\xe2\x82'),
    "surrogate bytes": post(b'{"a": "\xed\xa0\x80"}'),
    "deep": post(b"[" * 20000 + b"]" * 20000),
    "content type params": post(b"{}", b"Content-Type:  Application/JSON ; charset=utf-8\r\n"),
    "wrong content type": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: text/plain\r\n\r\n",
    "no content type": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "no length": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\r\n",
    "bad length": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: ten\r\n\r\n",
    "negative length": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: -4\r\n\r\n",
    "length with spaces": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length:  +2_0 \r\n\r\n"
    + b'{"idle_compact_wait":60}'[:20],
    "length past body": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n{}",
    "length past int64": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 99999999999999999999\r\n\r\n",
    "length over the cap": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 65537\r\n\r\n",
    "length at the cap": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 65536\r\n\r\n{}",
    "query on path": post(b'{"idle_compact_wait": 90}', path=b"/api/config?x=1"),
    "wrong path": b"POST /api/stats HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
    "foreign origin": b"POST /api/config HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil\r\n\r\n",
    "local origin": post(
        b'{"idle_compact_wait": 100}',
        b"Content-Type: application/json\r\nOrigin: http://localhost:{port}\r\n",
    ),
    "foreign host": b"POST /api/config HTTP/1.1\r\nHost: evil\r\n\r\n",
    "host hidden after vertical tab": b"POST /api/config HTTP/1.1\r\nX: a\x0bHost: 127.0.0.1:{port}\r\n"
    b"Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
    "content type after vertical tab": post(b"{}", b"Content-Type: \x0bapplication/json\r\n"),
}


def random_value(rng, depth=0):
    """A JSON value of any type, mostly small."""
    kind = rng.randrange(10 if depth < 2 else 7)
    if kind == 0:
        return None
    if kind == 1:
        return rng.choice([True, False])
    if kind == 2:
        return rng.choice([0, 1, -3, 10**20, 2**63, 50000, 120000])
    if kind == 3:
        return rng.choice([0.0, 0.5, 1.5e300, -2.25, 1e-7, 123456.789])
    if kind in (4, 5, 6):
        return rng.choice(["", "sent", "error", "skipped-x", "é中", "a\nb", "regret"])
    if kind in (7, 8):
        return [random_value(rng, depth + 1) for _ in range(rng.randrange(3))]
    return {f"k{i}": random_value(rng, depth + 1) for i in range(rng.randrange(3))}


def random_ts(rng, now):
    """A timestamp that sits clear of every liveness and day-window boundary."""
    choice = rng.randrange(12)
    if choice == 0:
        return random_value(rng)
    if choice == 1:
        return int(now - rng.choice(SAFE_AGES))
    return now - rng.choice(SAFE_AGES) - rng.random() * 30


def random_outcome(rng, now, sessions):
    record = {
        "ts": random_ts(rng, now),
        "tokens": rng.choice([0, 15000, 45000, 80000, 120000, 160000, -5, 1.5e5, "x", None]),
        "session_id": rng.choice(sessions),
    }
    for key in ("cwd", "threshold", "ceiling", "compacted", "post_tokens", "decision"):
        if rng.random() < 0.4:
            record[key] = random_field(rng, key)
    return record


def random_field(rng, key):
    """A value for one outcome field, often of the expected type."""
    expected = {
        "cwd": ["/a/b", "/a/b/", "", "/", "/x/été"],
        "threshold": [60000, 0, 70000.5, None],
        "ceiling": [120000, 0, 2**70],
        "compacted": [True, False, 1, "yes"],
        "post_tokens": [10000, 30000, None, 0, 1e400],
        "decision": ["regret", "keep", None],
    }
    return rng.choice(expected[key]) if rng.random() < 0.8 else random_value(rng)


def add_random_recall_fields(rng, entry):
    """Turns a random log entry into a recall row with fields of any type."""
    entry["hook"] = "recall"
    entry["event"] = rng.choice(
        ["recall_index", "recall_inject", "recall_miss", "recall_error", "other", None]
    )
    entry["session_id"] = rng.choice([SESSION, OTHER_SESSION, "", 3, None])
    entry["chars"] = rng.choice([0, 400, 5120, -1, 2.5, True, "9", 10**12])
    entry["chunks"] = rng.choice([0, 12, 42, -1, 1.5, False, "x"])


def random_log_entry(rng, now):
    entry = {
        "ts": random_ts(rng, now),
        "hook": rng.choice(["idle-compact", "context-guard", "ctxwarn", 7, None]),
        "result": rng.choice(
            [
                "sent",
                "compact-confirmed",
                "skipped-cache",
                "skipped-other",
                "queued",
                "error",
                "worker-error-after-send",
                "fine",
                None,
            ]
        ),
    }
    if rng.random() < 0.3:
        entry["cache_ratio"] = rng.choice([0.4, 0.95, 1, True, "x"])
    if rng.random() < 0.2:
        entry["error"] = random_value(rng)
    if rng.random() < 0.3:
        add_random_recall_fields(rng, entry)
    return entry


def random_line(rng, record):
    """A record as a JSONL line, now and then broken."""
    roll = rng.random()
    if roll < 0.04:
        return "{broken"
    if roll < 0.06:
        return json.dumps(random_value(rng))
    return json.dumps(record, ensure_ascii=rng.random() < 0.5)


BAD_REQUEST_LINES = {
    "simple post",
    "one word",
    "four words",
    "bad version",
    "version letters",
    "version too new",
    "version long",
}


def python_sends_headers_for_bad_lines():
    """From Python 3.13.17, parse_request answers a bad request line with a status line and headers."""
    source = inspect.getsource(http.server.BaseHTTPRequestHandler.parse_request)
    return "self.request_version = ''" in source


@unittest.skipUnless(ON_PY313, "the dashboard port follows Python 3.13")
@skip_without(BINARY)
class DashboardParity(unittest.TestCase):
    maxDiff = None

    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.layout = Layout(cls.temp.name)
        write_fixtures(cls.layout)
        cls.pair = Pair(cls.layout)

    @classmethod
    def tearDownClass(cls):
        cls.pair.stop()
        cls.temp.cleanup()

    def answers(self, raw, read_event=False):
        python = exchange(self.pair.python_port, raw, read_event)
        rust = exchange(self.pair.rust_port, raw, read_event)
        ports = (self.pair.python_port, self.pair.rust_port)
        return masked(python, *ports), masked(rust, *ports)

    def assert_same(self, raw, read_event=False):
        python, rust = self.answers(raw, read_event)
        self.assertEqual(rust, python)
        return python

    def test_every_get_case(self):
        for name, raw in GET_CASES.items():
            with self.subTest(name):
                if name in BAD_REQUEST_LINES and not python_sends_headers_for_bad_lines():
                    self.skipTest("this Python answers a bad request line without a status line")
                self.assert_same(raw)

    def test_live_stream_first_event(self):
        for raw in (
            get(b"/api/live"),
            get(b"/api/live?days=1", b"Origin: http://127.0.0.1:{port}\r\n"),
        ):
            with self.subTest(raw[:30]):
                answer = self.assert_same(raw, read_event=True)
                self.assertIn(b"data: {", answer)

    def test_log_lines_python_crashes_on(self):
        log = self.layout.state / "log.jsonl"
        kept = log.read_bytes()
        for line in CRASHING_LOG_LINES:
            with self.subTest(line):
                replace_bytes(log, kept + line.encode() + b"\n")
                self.assert_same(get(b"/api/stats"))
                self.assert_same(get(b"/api/live"), read_event=True)
        replace_bytes(log, kept)

    def test_rows_that_are_not_objects_are_skipped_by_both(self):
        for name in ("log.jsonl", "session-outcomes.jsonl"):
            path = self.layout.state / name
            kept = path.read_bytes()
            for line in NON_OBJECT_LINES:
                with self.subTest(file=name, line=line):
                    replace_bytes(path, kept + line.encode() + b"\n")
                    for request in (
                        get(b"/api/stats"),
                        get(b"/api/stats?days=1"),
                        get(b"/api/timeline?days=7"),
                    ):
                        self.assertIn(b" 200 ", self.assert_same(request).split(b"\r\n")[0])
            replace_bytes(path, kept)

    def test_rows_with_a_bad_time_or_name_are_skipped_by_both(self):
        for name in ("log.jsonl", "session-outcomes.jsonl"):
            path = self.layout.state / name
            kept = path.read_bytes()
            for line in UNUSABLE_ROWS:
                row = line.replace("<NOW>", str(time.time() - 60))
                with self.subTest(file=name, line=line):
                    replace_bytes(path, kept + row.encode() + b"\n")
                    for request in (get(b"/api/stats?days=1"), get(b"/api/timeline?days=7")):
                        self.assertIn(b" 200 ", self.assert_same(request).split(b"\r\n")[0])
            replace_bytes(path, kept)

    def test_post_leaves_a_broken_config_json_alone(self):
        for text in ("not json", '{"idle_compact_wait": 99,}', "[1]"):
            with self.subTest(text):
                python, rust = self.post_from(POST_CASES["update tokens"], text)
                self.assertEqual(rust, python)
                self.assertNotIn(b" 200 ", python[0].split(b"\r\n")[0])
                self.assertEqual(python[1], text.encode())

    def test_stats_reads_the_transcript(self):
        answer = self.assert_same(get(b"/api/timeline"))
        self.assertIn(b'"by": "auto"', answer)

    def test_compaction_dedup_and_out_of_order_readings(self):
        outcomes = self.dedup_outcomes(time.time())
        write_jsonl(self.layout.state / "session-outcomes.jsonl", outcomes)
        try:
            answer = self.assert_same(get(b"/api/stats"))
            self.assert_same(get(b"/api/timeline"))
            compaction = json.loads(answer.partition(b"\r\n\r\n")[2])["compaction"]
            self.assertEqual(compaction["total_compacted"], 3)
            self.assertEqual(compaction["total_savings"], 310000)
        finally:
            write_fixtures(self.layout)

    def dedup_outcomes(self, now):
        base = now - 3000
        logged = {"compacted": True, "decision": "sent"}
        sessions = ("aaaaaaaaaaaa-1", "bbbbbbbbbbbb-1", "cccccccccccc-1")
        return [
            {
                "ts": base,
                "session_id": sessions[0],
                "tokens": 150000,
                "post_tokens": 40000,
                **logged,
            },
            {"ts": base + 300, "session_id": sessions[0], "tokens": 40000},
            {"ts": base, "session_id": sessions[1], "tokens": 150000, **logged},
            {"ts": base + 180, "session_id": sessions[1], "tokens": 40000},
            {"ts": base, "session_id": sessions[2], "tokens": 150000},
            {"ts": base + 200, "session_id": sessions[2], "tokens": 148000},
            {"ts": base + 100, "session_id": sessions[2], "tokens": 60000},
        ]

    def post_from(self, raw, config_text):
        """POST on each side from the same config.json; the answers and the files left."""
        config = self.layout.state / "config.json"
        results = []
        for port in (self.pair.python_port, self.pair.rust_port):
            self.reset_config(config, config_text)
            answer = masked(exchange(port, raw), self.pair.python_port, self.pair.rust_port)
            left = same_line_ends(config.read_bytes()) if config.exists() else None
            mode = config.stat().st_mode & 0o777 if config.exists() else None
            results.append((answer, left, mode))
        self.reset_config(config, None)
        return results

    def reset_config(self, config, text):
        if config.is_dir():
            shutil.rmtree(config)
        elif config.exists():
            config.unlink()
        if text is not None:
            config.write_text(text, encoding="utf-8", newline="\n")

    def test_every_post_case(self):
        starting = (None, '{"other": [1, {"x": "\\ud83d"}], "idle_compact_wait": 99}\n', "not json")
        for name, raw in POST_CASES.items():
            for config_text in starting:
                with self.subTest(name, config=config_text):
                    python, rust = self.post_from(raw, config_text)
                    self.assertEqual(rust, python)

    def test_post_over_unusual_config_files(self):
        deep = "[" * 990 + "]" * 990
        cases = {
            "deep existing value": '{"x": ' + deep + "}",
            "too deep to read": "[" * 10000 + "]" * 10000,
            "nan inside": '{"x": NaN, "y": 1e400}',
            "list file": "[1]",
        }
        for name, text in cases.items():
            with self.subTest(name):
                python, rust = self.post_from(POST_CASES["update tokens"], text)
                self.assertEqual(rust, python)

    def test_post_when_config_folder_is_a_file(self):
        state = self.layout.state
        moved = state.with_name("context-guard.moved")
        os.replace(state, moved)
        try:
            state.write_text("file", encoding="utf-8", newline="\n")
            self.assert_same(POST_CASES["update tokens"])
        finally:
            state.unlink()
            os.replace(moved, state)

    def test_config_reads_every_source(self):
        config = self.layout.state / "config.json"
        texts = (
            '{"idle_compact_tokens": 300000, "idle_compact_ceiling": 30000.7, "idle_compact_cache_ratio": 2}',
            '{"idle_compact_tokens": true, "idle_compact_wait": 1e400, "idle_compact_cache_ratio": 0.5}',
            "[" * 10000 + "]" * 10000,
            '{"idle_compact_wait": 45}',
        )
        for text in texts:
            with self.subTest(text[:40]):
                config.write_text(text, encoding="utf-8", newline="\n")
                self.assert_same(get(b"/api/config"))
                self.assert_same(get(b"/api/stats"))
        config.unlink()

    def test_missing_and_broken_files(self):
        dist = self.layout.dashboard / "dist" / "main.js"
        index = self.layout.dashboard / "index.html"
        module = self.layout.module
        saved = {path: path.read_bytes() for path in (dist, index, module)}
        try:
            dist.unlink()
            index.unlink()
            index.mkdir()
            module.unlink()
            for raw in (get(b"/"), get(b"/main.js"), get(b"/api/config"), get(b"/api/stats")):
                with self.subTest(raw[:20]):
                    self.assert_same(raw)
            self.assert_same(POST_CASES["update tokens"])
            if not ON_WINDOWS:
                dist.symlink_to("/etc/hosts")
                self.assert_same(get(b"/dist/main.js"))
        finally:
            dist.unlink(missing_ok=True)
            index.rmdir()
            for path, data in saved.items():
                path.write_bytes(data)

    def test_seeded_fuzz_over_logs_and_outcomes(self):
        rng = random.Random(FUZZ_SEED)
        sessions = [SESSION, OTHER_SESSION, "short", "", "x" * 40, None, 5]
        for case in range(FUZZ_CASES):
            now = time.time()
            outcomes = [random_outcome(rng, now, sessions) for _ in range(rng.randrange(25))]
            entries = [random_log_entry(rng, now) for _ in range(rng.randrange(25))]
            write_jsonl(
                self.layout.state / "session-outcomes.jsonl",
                [random_line(rng, r) for r in outcomes],
            )
            write_jsonl(self.layout.state / "log.jsonl", [random_line(rng, r) for r in entries])
            days = rng.choice([b"", b"?days=1", b"?days=7", b"?days=30"])
            for path in (b"/api/stats", b"/api/timeline"):
                with self.subTest(case=case, path=path):
                    self.assert_same(get(path + days))
        write_fixtures(self.layout)


INFO_VARYING = ("server", "pid", "started_at", "uptime_s", "port")
INFO_KEYS = ["server", "version", "started_at", "uptime_s", "port", "pid", "files"]
FILE_KEYS = ["name", "path", "bytes", "mtime"]


def split_answer(answer):
    """(status line, headers without the varying ones, parsed JSON body) of one answer."""
    head, _, body = answer.partition(b"\r\n\r\n")
    lines = head.decode().split("\r\n")
    varying = ("Date: ", "Server: ", "Content-Length: ")
    kept = [line for line in lines[1:] if not line.startswith(varying)]
    return lines[0], kept, json.loads(body)


def info_of(port):
    """The parsed /api/info answer of one server."""
    return split_answer(exchange(port, get(b"/api/info")))


def without_varying(info):
    return {key: value for key, value in info.items() if key not in INFO_VARYING}


@unittest.skipUnless(ON_PY313, "the dashboard port follows Python 3.13")
@skip_without(BINARY)
class DashboardInfoParity(unittest.TestCase):
    maxDiff = None

    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.layout = Layout(cls.temp.name)
        write_fixtures(cls.layout)
        scripts = cls.layout.home / ".claude" / "scripts"
        scripts.mkdir(parents=True)
        (scripts / "VERSION").write_text("v9.8.7\nsecond line\n", encoding="utf-8", newline="\n")
        cls.pair = Pair(cls.layout)

    @classmethod
    def tearDownClass(cls):
        cls.pair.stop()
        cls.temp.cleanup()

    def both(self):
        python = info_of(self.pair.python_port)
        rust = info_of(self.pair.rust_port)
        return python, rust

    def test_same_status_headers_and_document_apart_from_the_varying_fields(self):
        (py_status, py_headers, py_info), (rs_status, rs_headers, rs_info) = self.both()
        self.assertEqual(rs_status, py_status)
        self.assertEqual(rs_headers, py_headers)
        self.assertEqual(without_varying(rs_info), without_varying(py_info))

    def test_the_varying_fields_have_the_same_types_and_their_own_values(self):
        (_, _, py_info), (_, _, rs_info) = self.both()
        self.assertEqual(list(py_info), INFO_KEYS)
        self.assertEqual(list(rs_info), INFO_KEYS)
        self.assertEqual((py_info["server"], rs_info["server"]), ("python", "rust"))
        self.assertEqual(py_info["port"], self.pair.python_port)
        self.assertEqual(rs_info["port"], self.pair.rust_port)
        self.assertEqual(py_info["pid"], self.pair.python.pid)
        self.assertEqual(rs_info["pid"], self.pair.rust.pid)
        for info in (py_info, rs_info):
            self.assertIsInstance(info["started_at"], float)
            self.assertIsInstance(info["uptime_s"], (int, float))
            self.assertGreaterEqual(info["uptime_s"], 0)
            self.assertAlmostEqual(info["started_at"] + info["uptime_s"], time.time(), delta=5)

    def test_the_version_comes_from_the_installed_version_file(self):
        (_, _, py_info), (_, _, rs_info) = self.both()
        self.assertEqual((py_info["version"], rs_info["version"]), ("v9.8.7", "v9.8.7"))

    def test_files_list_the_three_data_files_with_tilde_paths(self):
        (_, _, py_info), (_, _, rs_info) = self.both()
        for info in (py_info, rs_info):
            self.assertEqual(
                [(f["name"], f["path"]) for f in info["files"]],
                [
                    ("log.jsonl", "~/.claude/context-guard/log.jsonl"),
                    ("session-outcomes.jsonl", "~/.claude/context-guard/session-outcomes.jsonl"),
                    ("config.json", "~/.claude/context-guard/config.json"),
                ],
            )
            self.assertTrue(all(list(f) == FILE_KEYS for f in info["files"]))

    def test_a_missing_file_is_null_and_a_present_one_has_its_size_and_mtime(self):
        config = self.layout.state / "config.json"
        config.unlink(missing_ok=True)
        (_, _, py_info), (_, _, rs_info) = self.both()
        self.assertEqual(py_info["files"], rs_info["files"])
        self.assertEqual(py_info["files"][2]["bytes"], None)
        self.assertEqual(py_info["files"][2]["mtime"], None)
        config.write_text('{"a": 1}', encoding="utf-8", newline="\n")
        try:
            (_, _, py_info), (_, _, rs_info) = self.both()
            self.assertEqual(py_info["files"], rs_info["files"])
            self.assertEqual(py_info["files"][2]["bytes"], 8)
            self.assertIsInstance(py_info["files"][2]["mtime"], float)
        finally:
            config.unlink()

    def test_a_missing_version_file_reads_unknown_on_both(self):
        version = self.layout.home / ".claude" / "scripts" / "VERSION"
        kept = version.read_bytes()
        version.unlink()
        try:
            (_, _, py_info), (_, _, rs_info) = self.both()
            self.assertEqual((py_info["version"], rs_info["version"]), ("unknown", "unknown"))
        finally:
            replace_bytes(version, kept)

    def test_odd_line_breaks_in_the_version_file_read_the_same(self):
        version = self.layout.home / ".claude" / "scripts" / "VERSION"
        kept = version.read_bytes()
        cases = (
            b"1.2\x0c3\r\n",
            b"4.0\r5\n",
            b"1.2\xc2\x853\n",
            b" \x1c1.0\x1c\n",
            b"\t v2.0 \r\n",
            b"\xef\xbb\xbf2.0\n",
            b"\xff\xfe3.0\n",
            b"\n5.0\n",
        )
        try:
            for content in cases:
                replace_bytes(version, content)
                (_, _, py_info), (_, _, rs_info) = self.both()
                with self.subTest(content):
                    self.assertEqual(py_info["version"], rs_info["version"])
        finally:
            replace_bytes(version, kept)

    def test_refusals_match_the_other_endpoints(self):
        cases = (
            b"GET /api/info HTTP/1.1\r\nHost: evil.example\r\n\r\n",
            b"GET /api/info HTTP/1.1\r\n\r\n",
        )
        for raw in cases:
            python = masked(exchange(self.pair.python_port, raw), self.pair.python_port)
            rust = masked(exchange(self.pair.rust_port, raw), self.pair.rust_port)
            with self.subTest(raw):
                self.assertEqual(rust, python)

    def test_a_foreign_origin_gets_no_cors_header(self):
        raw = get(b"/api/info", b"Origin: http://evil.example\r\n")
        for port in (self.pair.python_port, self.pair.rust_port):
            _, headers, _ = split_answer(exchange(port, raw))
            self.assertFalse([h for h in headers if h.startswith("Access-Control")])

    def test_last_ts_per_hook_matches_and_is_the_newest_timestamp(self):
        python = exchange(self.pair.python_port, get(b"/api/stats"))
        rust = exchange(self.pair.rust_port, get(b"/api/stats"))
        py_hooks = split_answer(python)[2]["hooks"]
        rs_hooks = split_answer(rust)[2]["hooks"]
        self.assertEqual(rs_hooks, py_hooks)
        self.assertTrue(py_hooks)
        for name, stat in py_hooks.items():
            with self.subTest(name):
                self.assertIn("last_ts", stat)
        self.assertTrue(any(stat["last_ts"] is not None for stat in py_hooks.values()))

    def test_live_stream_does_not_carry_info(self):
        answer = exchange(self.pair.rust_port, get(b"/api/live"), read_event=True)
        self.assertNotIn(b'"uptime_s"', answer)


@unittest.skipUnless(ON_PY313, "the dashboard port follows Python 3.13")
@skip_without(BINARY)
class DashboardEnvParity(unittest.TestCase):
    """Settings from environment variables, read with Python's int() and float()."""

    maxDiff = None

    def test_environment_values(self):
        cases = (
            {"IDLE_COMPACT_TOKENS": " 1_000 ", "IDLE_COMPACT_CACHE_RATIO": "inf"},
            {
                "IDLE_COMPACT_TOKENS": "0",
                "IDLE_COMPACT_CEILING": "9" * 30,
                "IDLE_COMPACT_WAIT": "x",
            },
            {
                "IDLE_COMPACT_CACHE_RATIO": "nan",
                "IDLE_COMPACT_CEILING": "-5",
                "IDLE_COMPACT_WAIT": "1e3",
            },
            {"IDLE_COMPACT_CACHE_RATIO": " 1_0.5e-1 ", "IDLE_COMPACT_TOKENS": "+70000"},
        )
        for env in cases:
            with self.subTest(env=env), tempfile.TemporaryDirectory() as temp:
                layout = Layout(temp)
                write_fixtures(layout)
                pair = Pair(layout, env)
                try:
                    for raw in (get(b"/api/config"), get(b"/api/stats")):
                        python = masked(exchange(pair.python_port, raw), pair.python_port)
                        rust = masked(exchange(pair.rust_port, raw), pair.rust_port)
                        self.assertEqual(rust, python)
                finally:
                    pair.stop()


FAKE_SESSION_PS = """#!/bin/sh
[ -n "$FAKE_PS_BROKEN" ] && exit 1
listed=$(/bin/ps "$@") || exit $?
printf '%s\\n' "$listed" | awk '$1 < 5100 || $1 > 5199'
for proc in "$FAKE_PS_PROCS"/*; do
  [ -f "$proc" ] && printf '%s %s\\n' "${proc##*/}" "$(cat "$proc")"
done
exit 0
"""
LIVE_CLAUDE_PS = "00:30 /usr/local/bin/claude\n"
REPLACED_SESSION_PID = 5101
BUSY_SESSION_PID = 5102
DEAD_SESSION_PID = 5103
BUSY_OLD_SESSION = "old-session-id-1"


def write_session_file(layout, pid, current, former=(), status=None):
    folder = layout.home / ".claude" / "sessions"
    folder.mkdir(parents=True, exist_ok=True)
    body = {
        "pid": pid,
        "sessionId": current,
        "startedAt": int((time.time() - 30) * 1000),
        "formerNames": [{"name": "x", "sessionId": sid} for sid in former],
    }
    if status:
        body["status"] = status
    (folder / f"{pid}.json").write_text(json.dumps(body), encoding="utf-8", newline="\n")


REUSED_PS = "00:30 /bin/zsh\n"
GARBLED_PS = "garbled\n"
SPACED_CLAUDE_PS = "00:30 /Applications/My App/claude\n"
HUGE_PID = 99999999999999999999


def session_fake_bin(live_pids, reused_pids=(), garbled_pids=(), broken=False, spaced_pids=()):
    folder = Path(tempfile.mkdtemp(prefix="dashboard-fakeps-"))
    procs = folder / "procs"
    procs.mkdir()
    (folder / "ps").write_text(FAKE_SESSION_PS, encoding="utf-8", newline="\n")
    (folder / "ps").chmod(0o755)
    for pid in live_pids:
        (procs / str(pid)).write_text(LIVE_CLAUDE_PS, encoding="utf-8", newline="\n")
    for pid in reused_pids:
        (procs / str(pid)).write_text(REUSED_PS, encoding="utf-8", newline="\n")
    for pid in garbled_pids:
        (procs / str(pid)).write_text(GARBLED_PS, encoding="utf-8", newline="\n")
    for pid in spaced_pids:
        (procs / str(pid)).write_text(SPACED_CLAUDE_PS, encoding="utf-8", newline="\n")
    env = {"PATH": f"{folder}:/usr/bin:/bin", "FAKE_PS_PROCS": str(procs)}
    return {**env, "FAKE_PS_BROKEN": "1"} if broken else env


@unittest.skipUnless(ON_PY313, "the dashboard port follows Python 3.13")
@skip_without(BINARY)
class DashboardSessionFilesParity(unittest.TestCase):
    """Ended and busy sessions come from Claude Code's live-session files."""

    maxDiff = None

    def timeline(self, with_files, live_pids, reused_pids=(), saved=None, **ps):
        with tempfile.TemporaryDirectory() as temp:
            layout = Layout(temp)
            write_fixtures(layout)
            if with_files:
                self.write_files(layout)
            if saved is not None:
                (layout.state / "ended-sessions.json").write_text(json.dumps(saved))
            pair = Pair(layout, session_fake_bin(live_pids, reused_pids, **ps))
            try:
                raw = get(b"/api/timeline")
                python = masked(exchange(pair.python_port, raw), pair.python_port)
                rust = masked(exchange(pair.rust_port, raw), pair.rust_port)
            finally:
                pair.stop()
            self.written = self.read_saved(layout)
        self.assertEqual(rust, python)
        return json.loads(python.partition(b"\r\n\r\n")[2])

    def read_saved(self, layout):
        path = layout.state / "ended-sessions.json"
        return json.loads(path.read_text()) if path.exists() else None

    def write_files(self, layout):
        write_session_file(layout, REPLACED_SESSION_PID, "brand-new-session", [SESSION])
        write_session_file(layout, BUSY_SESSION_PID, BUSY_OLD_SESSION, status="busy")
        write_session_file(layout, DEAD_SESSION_PID, "another-new-one", [OTHER_SESSION])

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_a_replaced_session_is_dropped_and_a_busy_one_is_active(self):
        live = [REPLACED_SESSION_PID, BUSY_SESSION_PID]
        status = self.timeline(True, live)["session_status"]
        self.assertNotIn(SESSION[:12], status)
        self.assertEqual(status[BUSY_OLD_SESSION[:12]], "active")
        self.assertIn(OTHER_SESSION[:12], status)

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_a_pid_reused_by_another_program_does_not_drop_the_session(self):
        status = self.timeline(True, [BUSY_SESSION_PID], reused_pids=[REPLACED_SESSION_PID])
        self.assertIn(SESSION[:12], status["session_status"])

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_a_detected_ended_id_is_saved(self):
        self.timeline(True, [REPLACED_SESSION_PID])
        self.assertIn(SESSION, self.written)

    def test_a_saved_id_stays_dropped_without_any_process(self):
        saved = {SESSION: int(time.time())}
        status = self.timeline(False, [], saved=saved)["session_status"]
        self.assertNotIn(SESSION[:12], status)

    def test_a_saved_id_older_than_a_day_is_not_dropped(self):
        saved = {SESSION: int(time.time()) - 25 * 3600}
        status = self.timeline(False, [], saved=saved)["session_status"]
        self.assertIn(SESSION[:12], status)

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_without_live_processes_every_session_is_closed(self):
        status = self.timeline(True, [])["session_status"]
        self.assertIn(status.get(SESSION[:12]), (None, "closed"))
        self.assertIn(status.get(BUSY_OLD_SESSION[:12]), (None, "closed"))

    def test_without_a_working_ps_nothing_is_closed(self):
        status = self.timeline(True, [], broken=True)["session_status"]
        self.assertIn(SESSION[:12], status)
        self.assertNotEqual(status[SESSION[:12]], "closed")

    def test_a_missing_sessions_folder_changes_nothing(self):
        status = self.timeline(False, [REPLACED_SESSION_PID])["session_status"]
        self.assertIn(SESSION[:12], status)

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_a_session_no_file_names_is_closed_while_another_is_live(self):
        self.write_files = lambda layout: write_session_file(
            layout, BUSY_SESSION_PID, BUSY_OLD_SESSION, status="busy"
        )
        status = self.timeline(True, [BUSY_SESSION_PID])["session_status"]
        self.assertEqual(status[SESSION[:12]], "closed")
        self.assertEqual(status[OTHER_SESSION[:12]], "closed")
        self.assertEqual(status[BUSY_OLD_SESSION[:12]], "active")

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_an_unreadable_session_file_closes_nothing(self):
        def files(layout):
            write_session_file(layout, BUSY_SESSION_PID, BUSY_OLD_SESSION, status="busy")
            (layout.home / ".claude" / "sessions" / "5104.json").write_text('{"pid": 51')

        self.write_files = files
        status = self.timeline(True, [BUSY_SESSION_PID])["session_status"]
        self.assertEqual(status[SESSION[:12]], "active")

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_odd_pids_and_a_command_path_with_spaces_agree(self):
        def files(layout):
            write_session_file(layout, BUSY_SESSION_PID, BUSY_OLD_SESSION, status="busy")
            write_session_file(layout, HUGE_PID, SESSION)
            write_session_file(layout, 123456, OTHER_SESSION)

        self.write_files = files
        status = self.timeline(True, [], spaced_pids=[BUSY_SESSION_PID])["session_status"]
        self.assertEqual(status[BUSY_OLD_SESSION[:12]], "active")
        self.assertNotEqual(status[SESSION[:12]], "closed")
        self.assertEqual(status[OTHER_SESSION[:12]], "closed")

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_an_unreadable_process_line_closes_nothing(self):
        def files(layout):
            write_session_file(layout, BUSY_SESSION_PID, BUSY_OLD_SESSION, status="busy")
            write_session_file(layout, DEAD_SESSION_PID, SESSION)

        self.write_files = files
        status = self.timeline(True, [BUSY_SESSION_PID], garbled_pids=[DEAD_SESSION_PID])
        self.assertNotEqual(status["session_status"][SESSION[:12]], "closed")
        self.assertNotEqual(status["session_status"][OTHER_SESSION[:12]], "closed")

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_a_crashed_session_with_a_stale_file_is_closed(self):
        def files(layout):
            write_session_file(layout, BUSY_SESSION_PID, BUSY_OLD_SESSION, status="busy")
            write_session_file(layout, DEAD_SESSION_PID, SESSION)

        self.write_files = files
        status = self.timeline(True, [BUSY_SESSION_PID])["session_status"]
        self.assertIn(status.get(SESSION[:12]), (None, "closed"))

    @skip_on_windows("the fake ps is a shell script, and Windows has no ps")
    def test_an_idle_status_is_idle_at_once(self):
        self.write_files = lambda layout: write_session_file(
            layout, BUSY_SESSION_PID, SESSION, status="idle"
        )
        status = self.timeline(True, [BUSY_SESSION_PID])["session_status"]
        self.assertEqual(status[SESSION[:12]], "idle")


@unittest.skipUnless(ON_PY313, "the dashboard port follows Python 3.13")
@skip_without(BINARY)
class DashboardProcessParity(unittest.TestCase):
    """Start-up checks and shutdown, compared as exit codes and output."""

    def run_both(self, args):
        with tempfile.TemporaryDirectory() as temp:
            layout = Layout(temp)
            env = {"HOME": str(layout.home), "PATH": "/usr/bin:/bin", **windows_env(layout.home)}
            python = subprocess.run(
                [sys.executable, str(layout.dashboard / "server.py"), *args],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            rust = subprocess.run(
                [str(binary_path(BINARY)), "--dir", str(layout.dashboard), *args],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
        return python, rust

    def test_port_out_of_range(self):
        for port in ("80", "70000", "-1"):
            with self.subTest(port):
                python, rust = self.run_both(["--port", port])
                self.assertEqual((rust.returncode, rust.stderr), (python.returncode, python.stderr))

    def test_port_not_a_number(self):
        python, rust = self.run_both(["--port", "eighty"])
        self.assertEqual(rust.returncode, python.returncode)
        self.assertIn("invalid int value: 'eighty'", rust.stderr)

    @skip_on_windows("Windows has no SIGTERM: Popen.send_signal kills the process outright")
    def test_sigterm_prints_the_same_and_exits_zero(self):
        with tempfile.TemporaryDirectory() as temp:
            layout = Layout(temp)
            pair = Pair(layout)
            ports = (pair.python_port, pair.rust_port)
            python, rust = pair.stop()
        self.assertEqual(
            rust[1].replace(str(ports[1]), "<PORT>"), python[1].replace(str(ports[0]), "<PORT>")
        )
        self.assertEqual((python[0], rust[0]), (0, 0))

    def test_no_arguments_prints_stats_and_exits(self):
        with tempfile.TemporaryDirectory() as temp:
            layout = Layout(temp)
            result = subprocess.run(
                [str(binary_path(BINARY))],
                input="{}",
                env={"HOME": str(layout.home), "PATH": "/usr/bin:/bin", **windows_env(layout.home)},
                capture_output=True,
                text=True,
                timeout=10,
            )
        self.assertEqual(result.returncode, 0)
        self.assertIn('"session_outcomes": 0', result.stdout)


if __name__ == "__main__":
    unittest.main()
