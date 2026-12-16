"""Runs a Python hook and its compiled Rust twin on the same input and returns both sides.

Each side gets its own temp HOME, prepared by the same setup callable, so the state files each
writes can be compared. Binaries come from CTX_GUARD_RUST_BIN_DIR, else target/release. Test
classes call skip_without(binary) so the suite still passes where nothing was built, unless
CTX_GUARD_REQUIRE_BINARIES=1.
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
HOOKS_DIR = ROOT / "hooks"
BIN_DIR = Path(os.environ.get("CTX_GUARD_RUST_BIN_DIR", ROOT / "target" / "release"))
STATE_REL = Path(".claude") / "context-guard"
VOLATILE_KEYS = {"ts"}
TARGET_PYTHON = (3, 13, 17)
ON_TARGET_PYTHON = sys.version_info[:3] == TARGET_PYTHON
MILLIS_PATTERN = re.compile(r"\d{13}-\d+")
ON_WINDOWS = os.name == "nt"
EXE_SUFFIX = ".exe" if ON_WINDOWS else ""


def mask_error_text(value):
    """Python words its json errors differently from version to version (trailing commas in 3.13,
    nesting depth, even a 3.13 patch release for a \\u escape at the end of input), and the Rust
    port follows TARGET_PYTHON. On any other version only the wording of logged errors is left
    out of the comparison."""
    if isinstance(value, dict):
        return {
            key: "<error>" if key == "error" else mask_error_text(item)
            for key, item in value.items()
        }
    if isinstance(value, list):
        return [mask_error_text(item) for item in value]
    return value


def comparable(value):
    return value if ON_TARGET_PYTHON else mask_error_text(value)


def binary_path(name):
    return BIN_DIR / f"{name}{EXE_SUFFIX}"


REQUIRE_BINARIES = os.environ.get("CTX_GUARD_REQUIRE_BINARIES") == "1"


def skip_without(name):
    """With CTX_GUARD_REQUIRE_BINARIES=1 (set in CI) a missing binary fails the tests instead of
    skipping them, so a build that drops a twin cannot pass green."""
    present = REQUIRE_BINARIES or binary_path(name).is_file()
    return unittest.skipUnless(present, f"{name} binary not built")


def skip_on_windows(reason):
    return unittest.skipIf(ON_WINDOWS, f"unix only: {reason}")


LOCALE_DECODE = "Windows Python reads this file in the ANSI code page; the Rust twin reads UTF-8"
WINDOWS_RECURSION = "Windows CPython stops C recursion at depth 3000, not 10000"
WINDOWS_ERROR_TEXT = "the error text is worded by Windows Python, not by the Rust twin"


def decodes_differently(data):
    """Bytes that are not UTF-8 read differently on Windows only."""
    if not ON_WINDOWS:
        return False
    try:
        data.decode("utf-8")
    except UnicodeDecodeError:
        return True
    return False


def same_line_ends(data):
    """Windows Python writes "\r\n" in text mode; the Rust twins write "\n" on every OS."""
    if not ON_WINDOWS or data is None:
        return data
    if isinstance(data, bytes):
        return data.replace(b"\r\n", b"\n")
    return data.replace("\r\n", "\n")


def windows_env(home):
    """Windows finds the home folder in USERPROFILE, and Python needs SYSTEMROOT to start."""
    if not ON_WINDOWS:
        return {}
    return {"USERPROFILE": str(home), "SYSTEMROOT": os.environ.get("SYSTEMROOT", r"C:\Windows")}


def utf8_python_env():
    """Windows Python in UTF-8 mode reads files and writes stdout like Python on a unix runner."""
    return {"PYTHONUTF8": "1"} if ON_WINDOWS else {}


def base_env(home, path=None):
    """HOME and PATH for a clean run, plus what Windows needs to find the same home."""
    default_path = os.environ.get("PATH", "/usr/bin:/bin")
    return {"HOME": str(home), "PATH": path or default_path, **windows_env(home)}


def normalize_text(text, home):
    """Windows paths show up with backslashes and, in shell commands, with forward slashes."""
    for spelling in (str(home), Path(home).as_posix()):
        text = text.replace(spelling, "<HOME>")
    return MILLIS_PATTERN.sub("<ID>", text)


def normalize_value(value, home):
    if isinstance(value, dict):
        return {k: normalize_value(v, home) for k, v in value.items() if k not in VOLATILE_KEYS}
    if isinstance(value, list):
        return [normalize_value(v, home) for v in value]
    if isinstance(value, str):
        return normalize_text(value, home)
    return value


def parse_json_lines(text, home):
    rows = []
    for line in text.splitlines():
        try:
            rows.append(normalize_value(json.loads(line), home))
        except ValueError:
            rows.append(normalize_text(line, home))
    return rows


def parse_stdout(text, home):
    try:
        return normalize_value(json.loads(text), home)
    except ValueError:
        return normalize_text(text, home)


def snapshot_file(path, home):
    text = path.read_text(encoding="utf-8", errors="ignore")
    if path.suffix == ".jsonl":
        return parse_json_lines(text, home)
    if path.suffix == ".json":
        return parse_stdout(text, home)
    return normalize_text(text, home)


def snapshot_state(home):
    state = home / STATE_REL
    if not state.is_dir():
        return {}
    files = sorted(p for p in state.rglob("*") if p.is_file() and not p.name.endswith(".lock"))
    return {
        normalize_text(p.relative_to(state).as_posix(), home): snapshot_file(p, home) for p in files
    }


class Side:
    """What one run produced: exit code, parsed stdout, stderr and the state dir snapshot."""

    def __init__(self, result, home):
        self.returncode = result.returncode
        self.stdout = parse_stdout(result.stdout, home) if result.stdout.strip() else None
        self.stderr = result.stderr
        self.state = snapshot_state(home)
        self.home = home


def run_side(command, home, payload, env, args):
    stdin = (
        payload if isinstance(payload, str) else json.dumps(payload) if payload is not None else ""
    )
    clean_env = {**base_env(home), **(env or {})}
    result = subprocess.run(
        [*command, *args],
        input=stdin,
        capture_output=True,
        encoding="utf-8",
        env=clean_env,
        timeout=60,
    )
    return Side(result, home)


def payload_for(payload, home):
    if callable(payload):
        return payload(home)
    return payload


def run_pair(script, binary, payload=None, setup=None, env=None, args=()):
    """(python_side, rust_side). `setup(home)` and a callable `payload(home)` run once per side."""
    sides = []
    for command in ([sys.executable, str(HOOKS_DIR / script)], [str(binary_path(binary))]):
        home = Path(tempfile.mkdtemp())
        if setup:
            setup(home)
        sides.append(run_side(command, home, payload_for(payload, home), env, args))
    return tuple(sides)


class ParityCase(unittest.TestCase):
    """assert_parity checks exit code, stdout and every state file the two sides wrote."""

    maxDiff = None

    def assert_parity(self, python, rust):
        self.assertEqual(rust.returncode, python.returncode, rust.stderr[-500:])
        self.assertEqual(comparable(rust.stdout), comparable(python.stdout))
        self.assertEqual(comparable(rust.state), comparable(python.state))
