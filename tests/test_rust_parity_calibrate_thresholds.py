"""The Rust calibrate-thresholds must match hooks/calibrate-thresholds: exit code, stdout, stderr,
calibrated_thresholds.json and the log line.

Each side gets its own temp HOME from rust_parity.run_pair. calibrated_at and the log line's ts
come from the clock, so they are left out. Most records carry a ts in the future, which gives a
decay weight of exactly 1.0; the decay cases use ages far apart, so the few milliseconds between
the two runs cannot move a weighted median across a boundary.

The port follows Python 3.13, so the tests run only there. Accepted gaps, not compared:

* NaN tokens or regret values, which sort in an order close to but not always Python's.
* Real characters from U+10F800 up, which stand in for lone surrogates in Rust.
* The traceback: Rust prints one short line on stderr.
* A HOME that is not valid UTF-8.
"""

import json
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import (
    HOOKS_DIR,
    ON_WINDOWS,
    STATE_REL,
    WINDOWS_RECURSION,
    binary_path,
    run_pair,
    same_line_ends,
    skip_on_windows,
    skip_without,
    utf8_python_env,
    windows_env,
)

BINARY = "calibrate-thresholds"
SCRIPT = HOOKS_DIR / BINARY
ON_PY313 = sys.version_info[:2] == (3, 13)
FUTURE = 4_000_000_000
CLOCK_KEYS = {"calibrated_at"}
CLOCK_TEXT = re.compile(r'("calibrated_at": |"ts": )[-0-9.e+]+')
CLOCK_BYTES = re.compile(rb'("calibrated_at": |"ts": )[-0-9.e+]+')
FUZZ_CASES = 60
FUZZ_SEED = 20261215
NO_OUTCOMES = "No session outcomes found. Run sessions with auto-compact enabled first.\n"
NOT_ENOUGH = "Not enough data: need 5+ sessions per project.\n"


def without_clock(value):
    if isinstance(value, dict):
        return {k: without_clock(v) for k, v in value.items() if k not in CLOCK_KEYS}
    if isinstance(value, list):
        return [without_clock(v) for v in value]
    if isinstance(value, str):
        return CLOCK_TEXT.sub(r"\1<NOW>", value)
    return value


def raw_side(command, setup, args):
    """Exit code, stdout and the raw state files, for state too deep for the test to parse."""
    home = Path(tempfile.mkdtemp())
    setup(home)
    env = {
        "HOME": str(home),
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        **windows_env(home),
        **utf8_python_env(),
    }
    result = subprocess.run([*command, *args], capture_output=True, env=env, timeout=60)
    state = home / STATE_REL
    files = {
        p.name: CLOCK_BYTES.sub(rb"\1<NOW>", same_line_ends(p.read_bytes()))
        for p in sorted(state.iterdir())
        if p.is_file()
    }
    shutil.rmtree(home, ignore_errors=True)
    stdout = same_line_ends(result.stdout).replace(os.fsencode(home), b"<HOME>")
    return result.returncode, stdout, files


def encoded(row):
    if isinstance(row, bytes):
        return row
    if isinstance(row, str):
        return row.encode("utf-8", "surrogatepass")
    return json.dumps(row).encode()


def writer(outcomes=None, calibrated=None, extra=None):
    """A setup(home) that writes the outcome lines, the previous calibrated file and any other
    files given as {relative path: content}."""

    def setup(home):
        state = home / STATE_REL
        state.mkdir(parents=True)
        if outcomes is not None:
            (state / "session-outcomes.jsonl").write_bytes(
                b"".join(encoded(r) + b"\n" for r in outcomes)
            )
        if calibrated is not None:
            text = calibrated if isinstance(calibrated, (str, bytes)) else json.dumps(calibrated)
            (state / "calibrated_thresholds.json").write_bytes(
                text if isinstance(text, bytes) else text.encode()
            )
        for relative, content in (extra or {}).items():
            path = state / relative
            if content is None:
                path.mkdir(parents=True)
            else:
                path.write_bytes(content.encode())

    return setup


def record(tokens, **fields):
    return {"ts": FUTURE, "cwd": "/p", "tokens": tokens, **fields}


def project(cwd="/p", base=100000, count=6, **fields):
    return [record(base + i * 7919, cwd=cwd, **fields) for i in range(count)]


@skip_without(BINARY)
@unittest.skipUnless(ON_PY313, "the port follows Python 3.13")
class ParityBase(unittest.TestCase):
    maxDiff = None

    def pair(self, setup, args=()):
        return run_pair(BINARY, BINARY, setup=setup, env=utf8_python_env(), args=args)

    def assert_same(self, setup, args=(), code=0):
        python, rust = self.pair(setup, args)
        self.assertEqual(rust.returncode, python.returncode, rust.stderr[-500:])
        self.assertEqual(python.returncode, code, python.stderr[-800:])
        self.assertEqual(without_clock(rust.stdout), without_clock(python.stdout))
        self.assertEqual(without_clock(rust.state), without_clock(python.state))
        if code == 0:
            self.assertEqual(rust.stderr, python.stderr)
        return python

    def assert_crash(self, setup, args=()):
        python = self.assert_same(setup, args, code=1)
        self.assertIsNone(python.stdout)
        return python


class TestNothingToDo(ParityBase):
    def test_no_outcomes_file(self):
        python = self.assert_same(writer())
        self.assertEqual(python.stderr, NO_OUTCOMES)

    def test_only_blank_bad_and_non_dict_lines(self):
        python = self.assert_same(writer(["", "  ", "not json", "[1]", "3", '"x"']))
        self.assertEqual(python.stderr, NO_OUTCOMES)

    def test_too_few_usable_records(self):
        rows = project(count=4) + [
            record(True),
            record("9"),
            record(None),
            record(5, source="stop-hook"),
            record(5, source="session-snapshot"),
            {"ts": FUTURE, "cwd": "/p"},
        ]
        python = self.assert_same(writer(rows))
        self.assertEqual(python.stderr, NOT_ENOUGH)

    def test_only_regret_records(self):
        rows = [record(100000 + i, decision="regret", regret=0.9) for i in range(6)]
        python = self.assert_same(writer(rows))
        self.assertEqual(python.stderr, NOT_ENOUGH)

    def test_outcomes_not_utf8_crash(self):
        self.assert_crash(writer([record(1), b"\xff"]))


class TestCalibrate(ParityBase):
    def test_writes_the_file_logs_and_prints(self):
        python = self.assert_same(writer(project()))
        self.assertIn("calibrated_thresholds.json", python.state)
        self.assertIn("Calibrated 1 projects", python.stdout)

    def test_dry_run_prints_json_and_writes_nothing(self):
        python = self.assert_same(writer(project()), args=("--dry-run",))
        self.assertNotIn("calibrated_thresholds.json", python.state)
        self.assertIn("/p", python.stdout)

    def test_pools_labels_and_thresholds(self):
        rows = project(count=3, compacted=True) + project(base=150000, count=3, compacted=False)
        rows += [
            record(200000, compacted=False, threshold=180000),
            record(170000, compacted=False, threshold=180000),
            record(190000, compacted=False, threshold=None),
            record(210000, compacted=False, decision="would-send", threshold=1),
            record(220000, compacted=True, decision="worker-error"),
            record(230000, compacted=None),
            record(240000, compacted=1),
            record(250000.5, compacted=False, threshold=250000),
        ]
        for args in ((), ("--dry-run",)):
            with self.subTest(args=args):
                self.assert_same(writer(rows), args=args)

    def test_noncompact_pool_without_threshold_hits(self):
        rows = project(count=3, compacted=False) + project(base=300000, count=3, compacted=True)
        self.assert_same(writer(rows), args=("--dry-run",))

    def test_regret_bump(self):
        for regrets in (
            (0.9, 0.95, 0.7),
            (0.61, 0.62, 0.65, 0.3),
            (0.2, 0.3, 0.1),
            (1, 1, 0),
            (0.9, 0.9),
        ):
            with self.subTest(regrets=regrets):
                rows = project() + [record(1, decision="regret", regret=r) for r in regrets]
                rows.append(record(1, decision="regret", regret="high"))
                self.assert_same(writer(rows), args=("--dry-run",))

    def test_decay_weights(self):
        now = time.time()
        rows = [
            record(100000 + i * 50000, ts=now - age * 86400)
            for i, age in enumerate((1, 15, 45, 90, 200))
        ]
        rows += [
            record(1, decision="regret", regret=r, ts=now - age * 86400)
            for r, age in ((0.9, 2), (0.65, 40), (0.99, 100))
        ]
        rows.append({"cwd": "/p", "tokens": 400000})
        self.assert_same(writer(rows), args=("--dry-run",))

    def test_floor_ceiling_and_big_numbers(self):
        for tokens in (10, 10**30, 1e300, 123456.789):
            with self.subTest(tokens=tokens):
                rows = [record(tokens) for _ in range(5)]
                self.assert_same(writer(rows), args=("--dry-run",))

    def test_numbers_python_cannot_turn_into_int_crash(self):
        for tokens in (10**400, float("inf")):
            with self.subTest(tokens=tokens):
                self.assert_crash(writer([record(tokens) for _ in range(5)]))

    def test_threshold_that_cannot_be_compared_crashes(self):
        rows = project() + [record(5, compacted=False, threshold="x")]
        self.assert_crash(writer(rows))

    def test_projects_and_cwd_keys(self):
        rows = project("/a") + project("/b", count=4) + project("/c", base=50000)
        rows += [{"ts": FUTURE, "tokens": 90000 + i} for i in range(5)]
        rows += [record(80000, cwd=None) for _ in range(5)]
        rows += [record(70000 + i, cwd=c) for i, c in enumerate((1, 1.0, True, 1, 1))]
        self.assert_same(writer(rows), args=("--dry-run",))

    def test_mixed_cwd_keys_crash_after_the_file_is_written(self):
        rows = project("/a") + [record(70000 + i, cwd=2) for i in range(5)]
        python = self.assert_same(writer(rows), code=1)
        self.assertIn("calibrated_thresholds.json", python.state)
        self.assert_same(writer(rows), args=("--dry-run",))

    def test_unhashable_cwd_crashes(self):
        self.assert_crash(writer(project(cwd=["x"])))

    def test_non_ascii_and_surrogate_cwd(self):
        for cwd in ("/café", "/a\udcff"):
            with self.subTest(cwd=cwd):
                self.assert_same(writer(project(cwd=cwd)))


class TestPrevious(ParityBase):
    def test_damping_large_moves(self):
        for old in (500000, 30001, 110000, 1e9, 10**25):
            with self.subTest(old=old):
                self.assert_same(
                    writer(project(), {"/p": {"compact_threshold": old, "ceiling": 1}})
                )

    def test_previous_values_that_skip_damping(self):
        for prev in (
            None,
            0,
            {},
            {"compact_threshold": 0},
            {"compact_threshold": -5},
            {"compact_threshold": None},
        ):
            with self.subTest(prev=prev):
                self.assert_same(writer(project(), {"/p": prev}))

    def test_previous_values_that_crash(self):
        for prev in ([1], 5, "x", {"compact_threshold": "x"}, {"compact_threshold": [1]}):
            with self.subTest(prev=prev):
                self.assert_crash(writer(project(), {"/p": prev}))

    def test_unchanged_values_log_nothing(self):
        first = self.assert_same(writer(project()))
        calibrated = first.state["calibrated_thresholds.json"]
        again = self.assert_same(writer(project(), calibrated))
        self.assertNotIn("log.jsonl", again.state)

    def test_dropped_and_other_projects_are_logged(self):
        previous = {"/gone": {"compact_threshold": 90000, "ceiling": 180000}, "/odd": [1], "/z": 0}
        self.assert_same(writer(project(), previous))

    def test_previous_file_unreadable_or_not_an_object(self):
        for text in ("[1]", "not json", b"\xff", ""):
            with self.subTest(text=text):
                self.assert_same(writer(project(), text))

    @unittest.skipIf(ON_WINDOWS, WINDOWS_RECURSION)
    def test_deep_previous_value_crashes_the_log_line_after_the_write(self):
        for depth, code in ((9994, 0), (9995, 1)):
            with self.subTest(depth=depth):
                setup = writer(project(), '{"/p": {"ceiling": %s}}' % ("[" * depth + "]" * depth))
                python = raw_side([sys.executable, str(SCRIPT)], setup, ())
                self.assertEqual(raw_side([str(binary_path(BINARY))], setup, ()), python)
                self.assertEqual(python[0], code)
                self.assertIn("calibrated_thresholds.json", python[2])


class TestFiles(ParityBase):
    def test_log_path_that_cannot_be_written_is_skipped(self):
        self.assert_same(writer(project(), extra={"log.jsonl": None}))

    def test_calibrated_path_that_is_a_folder_crashes(self):
        python = self.assert_same(
            writer(project(), extra={"calibrated_thresholds.json": None}), code=1
        )
        self.assertIn("calibrated_thresholds.json.tmp", python.state)

    def test_existing_log_is_appended_to(self):
        self.assert_same(writer(project(), extra={"log.jsonl": '{"ts": 1, "hook": "x"}\n'}))


class TestFuzz(ParityBase):
    """Random outcome lines from the fields calibrate reads."""

    def row(self, rng):
        row = {"ts": rng.choice((FUTURE, FUTURE + 1)), "cwd": rng.choice(("/a", "/b"))}
        row["tokens"] = rng.choice((50000, 120000, 120001, 250000.5, 31000, True, "x"))
        for key, values in (
            ("compacted", (True, False, None, 1)),
            ("decision", ("regret", "skip", "would-send", "worker-lost", None)),
            ("regret", (0.1, 0.7, 0.95, 1, "x")),
            ("threshold", (None, 100000, 200000, 120001)),
            ("source", ("stop-hook", "hook")),
        ):
            if rng.random() < 0.6:
                row[key] = rng.choice(values)
        return row

    def test_random_outcomes(self):
        rng = random.Random(FUZZ_SEED)
        for case in range(FUZZ_CASES):
            rows = [self.row(rng) for _ in range(rng.randint(4, 30))]
            previous = {"/a": {"compact_threshold": rng.choice((60000, 200000, 0)), "ceiling": 1}}
            with self.subTest(case=case):
                python, rust = self.pair(writer(rows, previous))
                self.assertEqual(rust.returncode, python.returncode)
                self.assertEqual(without_clock(rust.stdout), without_clock(python.stdout))
                self.assertEqual(without_clock(rust.state), without_clock(python.state))


@skip_without(BINARY)
@unittest.skipUnless(ON_PY313, "the port follows Python 3.13")
@skip_on_windows("the stub binary is a /bin/sh script, which Windows cannot start")
class TestHandover(unittest.TestCase):
    """The Python script runs the compiled binary first, the way the hook commands do."""

    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        writer(project())(self.home)

    def tearDown(self):
        shutil.rmtree(self.home, ignore_errors=True)

    def python(self, *args, env=None):
        clean_env = {
            "HOME": str(self.home),
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            **(env or {}),
        }
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args], capture_output=True, env=clean_env, timeout=60
        )

    def stub(self, body, mode=0o755):
        path = self.home / ".claude" / "scripts" / "bin" / BINARY
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/bin/sh\n" + body)
        path.chmod(mode)
        return path

    def test_binary_output_and_status_are_passed_on(self):
        self.stub('echo "stub $*"\nexit 4\n')
        result = self.python("--dry-run")
        self.assertEqual((result.returncode, result.stdout), (4, b"stub --dry-run\n"))

    def test_signal_death_reads_as_128_plus_the_signal(self):
        self.stub("kill -TERM $$\n")
        self.assertEqual(self.python().returncode, 143)

    def test_a_binary_that_cannot_start_falls_back_to_python(self):
        for status in (126, 127):
            with self.subTest(status=status):
                self.stub(f"exit {status}\n")
                result = self.python("--dry-run")
                self.assertEqual(result.returncode, 0)
                self.assertIn(b'"compact_threshold"', result.stdout)

    def test_switched_off_or_not_executable_runs_python(self):
        self.stub("echo stub\nexit 4\n")
        self.assertIn(b'"/p"', self.python("--dry-run", env={"CTX_GUARD_COMPILED": "off"}).stdout)
        self.stub("echo stub\nexit 4\n", mode=0o644)
        self.assertIn(b'"/p"', self.python("--dry-run").stdout)

    def test_exec_failure_falls_back_to_python(self):
        path = self.stub("")
        path.write_text("not a program")
        result = self.python("--dry-run")
        self.assertEqual(result.returncode, 0)
        self.assertIn(b'"/p"', result.stdout)

    def test_the_real_binary_is_used_when_installed(self):
        real = self.home / "real" / BINARY
        real.parent.mkdir()
        shutil.copy(binary_path(BINARY), real)
        marker = self.home / "started"
        self.stub(f'echo "$@" > "{marker}"\nexec "{real}" "$@"\n')
        result = self.python()
        self.assertEqual(result.returncode, 0)
        self.assertEqual(marker.read_text(), "\n")
        self.assertTrue((self.home / STATE_REL / "calibrated_thresholds.json").is_file())
        self.assertIn(b"Calibrated 1 projects", result.stdout)


if __name__ == "__main__":
    unittest.main()
