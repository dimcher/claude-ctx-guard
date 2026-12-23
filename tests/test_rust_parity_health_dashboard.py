"""The Rust health-dashboard must print exactly what hooks/health-dashboard prints, byte for byte.

Both run against one temp HOME, since neither writes anything, with only HOME and PATH set (plus
the env a test adds). Each case runs in text mode and with --json. The generated_at stamp and
age_seconds are masked; signal ages are whole minutes or hours, so the two runs a few
milliseconds apart print the same age_human. When Python raises, the lines it printed before the
error are flushed and it exits 1, so a crash in the text report must stop Rust at the same line.

The port follows Python 3.13, so the tests run only there. Accepted gaps, not compared:

* NaN keys or values in places that get sorted.
* int() of --days with non-ASCII digits.
* Unassigned code points in a repr, and real characters from U+10F800 up, which stand in for
  lone surrogates in Rust.
* The traceback: Rust prints one short line on stderr.
* A PYTHONIOENCODING encoding other than UTF-8; only its error handler part is followed.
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
    EXE_SUFFIX,
    HOOKS_DIR,
    ON_WINDOWS,
    STATE_REL,
    WINDOWS_RECURSION,
    binary_path,
    same_line_ends,
    skip_on_windows,
    skip_without,
    utf8_python_env,
    windows_env,
)

BINARY = "health-dashboard"
SCRIPT = HOOKS_DIR / BINARY
ON_PY313 = sys.version_info[:2] == (3, 13)
GENERATED = re.compile(rb'(Generated: |"generated_at": ")[0-9: -]+')
AGE_SECONDS = re.compile(rb'"age_seconds": [-0-9.e+]+')
MODES = ((), ("--json",))
FUZZ_CASES = 40
FUZZ_SEED = 20261215
FUZZ_TEXT = (
    "sent",
    "compact-confirmed",
    "screen-not-safe",
    "paused-after-misses",
    "error",
    "idle-compact",
    "ctxwarn",
    "bash_spill",
    "mcp_trim",
    "bash_error",
    "shrink_failed",
    "x_error",
    "busy",
    "worker-error",
)
FUZZ_FIELDS = (
    "hook",
    "result",
    "event",
    "elapsed_ms",
    "session_id",
    "tty",
    "failed_check",
    "busy_match",
    "bytes",
    "bytes_shown",
    "budget_exceeded",
    "error",
    "version",
)
FUZZ_NUMBERS = ("elapsed_ms", "bytes", "bytes_shown")
HOOK_NAMES = (
    "bash-budget",
    "context-guard",
    "ctx-status",
    "ctxwarn",
    "idle-compact",
    "output-budget",
)


def masked(stdout):
    return AGE_SECONDS.sub(b'"age_seconds": <AGE>', GENERATED.sub(rb"\1<NOW>", stdout))


def encoded(row):
    if isinstance(row, bytes):
        return row
    if isinstance(row, str):
        return row.encode("utf-8", "surrogatepass")
    return json.dumps(row).encode()


class Home:
    """A temp HOME with the state folder and helpers to fill it."""

    def __init__(self):
        self.root = Path(tempfile.mkdtemp())
        self.state = self.root / STATE_REL
        self.state.mkdir(parents=True)
        self.now = time.time()

    def write(self, relative, content):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content if isinstance(content, bytes) else content.encode())
        return path

    def lines(self, name, rows):
        self.write(STATE_REL / name, b"".join(encoded(row) + b"\n" for row in rows))

    def log(self, *rows):
        self.lines("log.jsonl", rows)

    def outcomes(self, *rows):
        self.lines("session-outcomes.jsonl", rows)

    def entry(self, ago=100, **fields):
        return {"ts": self.now - ago, **fields}

    def signal(self, name, age):
        path = self.write(STATE_REL / "signals" / name, "{}")
        os.utime(path, (self.now - age, self.now - age))

    def binary(self, name, mode=0o755, body="#!/bin/sh\nexit 0\n"):
        path = self.write(Path(".claude") / "scripts" / "bin" / name, body)
        path.chmod(mode)
        return path


def run(command, home, args, env):
    clean_env = {
        "HOME": str(home),
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        **windows_env(home),
        **utf8_python_env(),
        **(env or {}),
    }
    result = subprocess.run([*command, *args], capture_output=True, env=clean_env, timeout=60)
    return result.returncode, masked(same_line_ends(result.stdout))


@skip_without(BINARY)
@unittest.skipUnless(ON_PY313, "the port follows Python 3.13")
class ParityBase(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        self.home = Home()

    def tearDown(self):
        shutil.rmtree(self.home.root, ignore_errors=True)

    def python(self, args, env=None):
        return run([sys.executable, str(SCRIPT)], self.home.root, args, env)

    def rust(self, args, env=None):
        return run([str(binary_path(BINARY))], self.home.root, args, env)

    def assert_same(self, *args, env=None, modes=MODES):
        """Both modes print the same bytes and exit the same way; returns the Python results."""
        results = []
        for mode in modes:
            python = self.python((*args, *mode), env)
            self.assertEqual(self.rust((*args, *mode), env), python, (args, mode))
            results.append(python)
        return results

    def assert_finished(self, *args, env=None):
        for code, _ in self.assert_same(*args, env=env):
            self.assertEqual(code, 0)

    def assert_crash_in_text_only(self, *args):
        text, as_json = self.assert_same(*args)
        self.assertEqual(text[0], 1)
        self.assertEqual(as_json[0], 0)

    def assert_crash(self, *args):
        for code, stdout in self.assert_same(*args):
            self.assertEqual((code, stdout), (1, b""))


class TestUnusableRows(ParityBase):
    def test_rows_with_a_bad_time_or_name_are_skipped(self):
        good = self.home.entry(hook="context-guard", result="wrapped")
        rows = (
            {**good, "ts": float("nan")},
            {**good, "ts": -5},
            {**good, "ts": self.home.now * 1000},
            {**good, "hook": ["x"]},
            {**good, "result": {"a": 1}},
            {**good, "session_id": ["a"]},
        )
        for row in rows:
            with self.subTest(row=str(row)):
                self.home.log(good, row)
                self.home.outcomes(row)
                self.assert_finished()


@skip_without(BINARY)
class TestEmptyAndArgs(ParityBase):
    def test_nothing_recorded(self):
        text, as_json = self.assert_same()
        self.assertIn(b"No signals found", text[1])
        self.assertEqual(json.loads(as_json[1])["sessions"], {"total_sessions": 0})

    def test_days_values(self):
        self.home.log(self.home.entry(ago=3 * 86400, hook="ctxwarn", result="ok"))
        for days in ("1", " +1_0 ", "x", "-1", "0", "-0", "1__0", "2.5", " 5　", "9" * 4301):
            with self.subTest(days=days):
                self.assert_same("--days", days)

    def test_last_valid_days_wins_and_a_trailing_days_is_ignored(self):
        self.assert_same("--days", "2", "--days", "nope", "--days")
        self.assert_same("--days", "--days", "3")

    def test_days_too_large_for_a_float_crashes(self):
        self.assert_crash("--days", "9" * 400)

    def test_days_large_but_finite(self):
        self.home.log(self.home.entry(hook="ctxwarn", result="ok"))
        self.assert_same("--days", "9" * 300)

    @skip_on_windows("a Windows command line is UTF-16 and cannot hold a byte that is not UTF-8")
    def test_days_not_utf8_is_ignored(self):
        self.assert_same(os.fsencode("--days"), b"\xff")


class TestLog(ParityBase):
    def test_lines_outside_the_window_or_not_dicts_are_skipped(self):
        home = self.home
        home.log(
            home.entry(hook="ctxwarn", result="ok"),
            home.entry(ago=30 * 86400, hook="ctxwarn", result="old"),
            {"ts": "1", "hook": "ctxwarn"},
            {"ts": True, "hook": "ctxwarn"},
            {"hook": "no-ts"},
            [1, 2],
            "not json",
            "",
            "   ",
            "\t" + json.dumps(home.entry(hook="spaced", result="ok")) + "  ",
            '{"ts": NaN, "hook": "nan"}',
            '{"ts": Infinity, "hook": "future"}',
        )
        self.assert_finished()

    def test_hook_statistics(self):
        home = self.home
        home.log(
            home.entry(hook="ctxwarn", result="ok", elapsed_ms=4),
            home.entry(hook="ctxwarn", result="ok", elapsed_ms=2.25),
            home.entry(hook="ctxwarn", result="error", elapsed_ms=10),
            home.entry(hook="ctxwarn", event="spill", elapsed_ms=None),
            home.entry(hook="ctxwarn", event="bash_error"),
            home.entry(hook="bash-budget", event=5),
            home.entry(result="ok"),
            home.entry(hook=None, result=None),
            home.entry(hook=7, result=True),
            home.entry(hook=7.0, result=1),
            home.entry(hook="big", result="ok", elapsed_ms=10**30),
            home.entry(hook="half", result="ok", elapsed_ms=0.25),
            home.entry(hook="half", result="ok", elapsed_ms=0.35),
        )
        self.assert_finished()

    def test_anomalies(self):
        home = self.home
        rows = [home.entry(ago=1000 - i * 100, result="sent", session_id="s1") for i in range(3)]
        rows += [
            home.entry(ago=5000, result="sent", tty="/dev/ttys1"),
            home.entry(ago=4900, result="sent"),
        ]
        rows += [
            home.entry(hook="ctxwarn", budget_exceeded=True),
            home.entry(hook="ctxwarn", event="time_budget_exceeded"),
            home.entry(hook="ctxwarn", event="shrink_failed"),
            home.entry(hook="bash-budget", event="bash_error", error="boom"),
            home.entry(hook="output-budget", event="mcp_error"),
            home.entry(hook="context-guard", event="trim_not_honored", version="2.1.0"),
            home.entry(hook="context-guard", event="trim_not_honored"),
        ]
        rows += [home.entry(hook="failing", result="error", error=f"e{i}") for i in range(4)]
        rows += [home.entry(hook="", event="x_error") for _ in range(3)]
        rows += [home.entry(hook=False, event="x_error", error=[1]) for _ in range(3)]
        home.log(*rows)
        self.assert_finished()

    def test_unhashable_hook_is_skipped(self):
        self.home.log(self.home.entry(hook=["a"], result="ok"))
        self.assert_finished()

    def test_text_elapsed_crashes(self):
        self.home.log(self.home.entry(hook="ctxwarn", result="ok", elapsed_ms="5"))
        self.assert_crash()

    def test_log_not_utf8_crashes(self):
        self.home.log(self.home.entry(hook="ctxwarn"), b"\xff\xfe")
        self.assert_crash()

    def test_mixed_result_keys_crash_the_text_sort(self):
        self.home.log(self.home.entry(hook="h", result="ok"), self.home.entry(hook="h", result=3))
        self.assert_crash_in_text_only()

    def test_escapable_surrogate_in_a_hook_name(self):
        self.home.log('{"ts": %r, "hook": "a\\udcff", "result": "ok"}' % self.home.now)
        self.assert_finished()
        self.assert_same(env={"LC_ALL": "en_US.UTF-8"})
        self.assert_finished(env={"PYTHONUTF8": "1", "LC_ALL": "en_US.UTF-8"})

    def test_pythonioencoding_error_handlers(self):
        self.home.log('{"ts": %r, "hook": "a\\udc80b", "result": "c\\ud800"}' % self.home.now)
        for value in (
            "utf-8:replace",
            ":ignore",
            "utf-8:backslashreplace",
            "utf-8:namereplace",
            "utf-8:surrogatepass",
            "utf-8:xmlcharrefreplace",
            "utf-8:surrogateescape",
            "utf-8:strict",
            "utf-8:Replace",
            "utf-8:",
            "utf-8",
        ):
            with self.subTest(value=value):
                self.assert_same(env={"PYTHONIOENCODING": value, "LANG": "en_US.UTF-8"})
                self.assert_same(env={"PYTHONIOENCODING": value, "PYTHONUTF8": "1"})

    def test_pythonioencoding_replace_lets_the_text_report_finish(self):
        self.home.log('{"ts": %r, "hook": "a\\udc80b", "result": "ok"}' % self.home.now)
        self.assert_finished(env={"PYTHONIOENCODING": "utf-8:replace", "LANG": "en_US.UTF-8"})

    def test_surrogate_no_locale_can_print(self):
        self.home.log('{"ts": %r, "hook": "h", "result": "b\\ud800"}' % self.home.now)
        self.assert_crash_in_text_only()

    def test_non_ascii_text(self):
        self.home.log(self.home.entry(hook="hé", result="日本"))
        self.assert_finished()
        self.assert_same(env={"LC_ALL": "en_US.UTF-8"})


class TestSignals(ParityBase):
    def test_ages_and_odd_entries(self):
        home = self.home
        for name, age in (
            ("ctxwarn.json", 120),
            ("old.json", 7200),
            ("days.json", 172800),
            ("future.json", -120),
            ("a.json.json", 60),
            ("notes.txt", 60),
        ):
            home.signal(name, age)
        (home.state / "signals" / "folder.json").mkdir()
        self.assert_finished()

    @skip_on_windows("creating a symlink needs admin rights on Windows")
    def test_dangling_symlink(self):
        self.home.signal("ctxwarn.json", 120)
        (self.home.state / "signals" / "gone.json").symlink_to(self.home.state / "missing")
        self.assert_finished()

    @skip_on_windows("Windows file names are UTF-16 and cannot hold a byte that is not UTF-8")
    def test_name_that_is_not_utf8(self):
        signals = self.home.state / "signals"
        signals.mkdir()
        path = os.path.join(os.fsencode(signals), b"bad\xff.json")
        try:
            with open(path, "w") as handle:
                handle.write("{}")
        except OSError:
            self.skipTest("this file system refuses names that are not UTF-8")
        os.utime(path, (self.home.now - 120, self.home.now - 120))
        self.assert_finished()
        self.assert_same(env={"LC_ALL": "en_US.UTF-8"})

    def test_signals_path_is_a_file(self):
        self.home.write(STATE_REL / "signals", "x")
        self.assert_finished()


class TestBudgets(ParityBase):
    def test_trims_and_files(self):
        home = self.home
        home.log(
            home.entry(hook="bash-budget", event="bash_spill", bytes=100),
            home.entry(hook="bash-budget", event="bash_spill"),
            home.entry(hook="bash-budget", event="bash_spill", bytes=2.5),
            home.entry(hook="output-budget", event="mcp_trim", bytes=900, bytes_shown=100),
            home.entry(hook="output-budget", event="mcp_trim", bytes=10, bytes_shown=50),
            home.entry(hook="output-budget", event="mcp_trim", bytes=True),
            home.entry(hook="idle-compact", result="cache-wait-candidate"),
        )
        home.write(
            STATE_REL / "trim-check.json",
            json.dumps(
                {
                    "verdicts": {
                        "2.1.0": {"honored": True},
                        "1.9.0": {"honored": False},
                        "2.0.0": {},
                        "3.0": "skip",
                        "10.0": {"honored": [1]},
                    }
                }
            ),
        )
        home.write(
            STATE_REL / "compact-points.json",
            json.dumps(
                {
                    "200000": [{"tokens": 150000}, {"tokens": 140000}, "x"],
                    "1000000": [],
                    "bad": {"tokens": 1},
                    "500000": [{"tokens": None}],
                    "600000": [{}],
                }
            ),
        )
        self.assert_finished()

    def test_files_that_are_not_objects_read_as_empty(self):
        self.home.write(STATE_REL / "trim-check.json", "[1]")
        self.home.write(STATE_REL / "compact-points.json", "not json")
        self.assert_finished()
        self.home.write(STATE_REL / "trim-check.json", b"\xff")
        self.home.write(
            STATE_REL / "compact-points.json", '{"w": [{"tokens": 1}, {"tokens": 1.0}]}'
        )
        self.assert_finished()

    def test_verdicts_that_are_not_a_dict_crash(self):
        for verdicts in ("[]", "null", '"x"'):
            with self.subTest(verdicts=verdicts):
                self.home.write(STATE_REL / "trim-check.json", '{"verdicts": %s}' % verdicts)
                self.assert_crash()

    def test_bytes_that_are_not_numbers_crash(self):
        for row in (
            {"event": "bash_spill", "bytes": None},
            {"event": "mcp_trim", "bytes": "9"},
            {"event": "mcp_trim", "bytes": 1, "bytes_shown": [2]},
        ):
            with self.subTest(row=row):
                self.home.log(self.home.entry(**row))
                self.assert_crash()

    @unittest.skipIf(ON_WINDOWS, WINDOWS_RECURSION)
    def test_deep_verdict_values_up_to_the_depth_python_reads(self):
        for depth, finished in ((9995, True), (9996, False)):
            with self.subTest(depth=depth):
                deep = "[" * depth + "]" * depth
                self.home.write(
                    STATE_REL / "trim-check.json", '{"verdicts": {"v": {"honored": %s}}}' % deep
                )
                if finished:
                    self.assert_finished()
                else:
                    self.assert_crash()

    def test_mixed_compact_points_crash_the_text_min(self):
        self.home.write(
            STATE_REL / "compact-points.json", '{"w": [{"tokens": 1}, {"tokens": "2"}]}'
        )
        self.assert_crash_in_text_only()


class TestSessions(ParityBase):
    def test_outcomes_summary(self):
        self.home.outcomes(
            {"compacted": True, "tokens": 120000},
            {"compacted": False, "tokens": 80001},
            {"compacted": 1, "tokens": 0},
            {"tokens": None},
            [1],
            "bad",
            "",
            {"compacted": [], "tokens": 2.5},
        )
        self.assert_finished()

    def test_average_rounds_to_zero_and_is_not_printed(self):
        self.home.outcomes({"tokens": 0.4}, {"compacted": True})
        self.assert_finished()

    def test_tokens_that_cannot_be_added_crash(self):
        for tokens in ("x", [1], 1e308):
            with self.subTest(tokens=tokens):
                rows = (
                    [{"tokens": tokens}, {"tokens": tokens}]
                    if tokens == 1e308
                    else [{"tokens": tokens}]
                )
                self.home.outcomes(*rows)
                self.assert_crash()

    def test_outcomes_not_utf8_crash(self):
        self.home.outcomes({"tokens": 1}, b"\xff")
        self.assert_crash()


class TestCompiled(ParityBase):
    def test_binaries_present_missing_and_not_executable(self):
        home = self.home
        home.binary("ctxwarn" + EXE_SUFFIX)
        home.binary("bash-budget" + EXE_SUFFIX, mode=0o644)
        (home.root / ".claude" / "scripts" / "bin" / ("idle-compact" + EXE_SUFFIX)).mkdir()
        home.write(STATE_REL / "rust-binaries.key", "  abc123\n")
        self.assert_finished()

    def test_switch_from_settings_and_shell(self):
        home = self.home
        for settings in (
            '{"env": {"CTX_GUARD_COMPILED": "off"}}',
            '{"env": {"CTX_GUARD_COMPILED": "on"}}',
            '{"env": {"CTX_GUARD_COMPILED": null}}',
            '{"env": []}',
            "[]",
            "not json",
            b"\xff",
        ):
            with self.subTest(settings=settings):
                home.write(Path(".claude") / "settings.json", settings)
                self.assert_finished()
                self.assert_same(env={"CTX_GUARD_COMPILED": "off"})

    def test_prompt_suggestion_warning_follows_the_setting_and_env(self):
        home = self.home
        home.log(
            home.entry(
                hook="idle-compact", result="screen-not-safe", failed_check="prompt-not-empty"
            ),
            home.entry(hook="idle-compact", result="screen-not-safe", failed_check="dialog"),
        )
        for settings in (
            '{"promptSuggestionEnabled": false}',
            '{"promptSuggestionEnabled": 0}',
            '{"promptSuggestionEnabled": true}',
            '{"env": {"CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION": "false"}}',
            '{"env": {"CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION": false}}',
            "{}",
            "not json",
        ):
            with self.subTest(settings=settings):
                home.write(Path(".claude") / "settings.json", settings)
                self.assert_finished()
                self.assert_same(env={"CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION": "false"})

    def test_blank_key_reads_as_none(self):
        self.home.write(STATE_REL / "rust-binaries.key", " \n")
        self.assert_finished()

    def test_key_not_utf8_crashes(self):
        self.home.write(STATE_REL / "rust-binaries.key", b"\xff")
        self.assert_crash()


class TestIdleCompactSends(ParityBase):
    def idle(self, ago=100, **fields):
        return self.home.entry(ago=ago, hook="idle-compact", **fields)

    def test_results_refusals_and_confirms(self):
        idle = self.idle
        rows = [
            idle(ago=900, result="sent", session_id="a"),
            idle(ago=880, result="compact-confirmed", session_id="a"),
            idle(ago=800, result="sent", session_id="b"),
            idle(ago=700, result="sent", session_id="b"),
            idle(ago=640, result="compact-confirmed", session_id="b"),
            idle(ago=600, result="compact-confirmed", session_id="b"),
            idle(ago=500, result="compact-confirmed", session_id="zzz"),
            idle(ago=450, result="sent"),
            idle(ago=460, result="compact-confirmed"),
            idle(result="paused-after-misses"),
            idle(result="paused-after-misses", tty="/dev/ttys2"),
            idle(result="screen-not-safe", failed_check="busy", busy_match="Running"),
            idle(result="screen-not-safe", failed_check="busy", busy_match="Running"),
            idle(result="screen-not-safe", failed_check="prompt"),
            idle(result="screen-not-safe", busy_match=["x"]),
            idle(result="screen-not-safe", failed_check=0, busy_match="Thinking"),
            idle(result="needs-compact"),
            idle(result="skipped"),
            idle(result="weird"),
            idle(result="weird"),
            idle(result="odd"),
            idle(result="rare"),
            idle(result="zeta"),
            self.home.entry(hook="ctxwarn", result="sent"),
        ]
        self.home.log(*rows)
        self.home.outcomes(
            {"ts": self.home.now - 50, "decision": "worker-error"},
            {"ts": self.home.now - 50, "decision": "worker-error-after-send"},
            {"ts": self.home.now - 30 * 86400, "decision": "worker-error"},
            {"ts": self.home.now - 50, "decision": ["worker-error"]},
        )
        self.assert_finished()

    def test_a_number_result_is_not_an_idle_compact_line(self):
        self.home.log(self.idle(result=5), self.idle(result=5.0))
        self.assert_finished()
        self.home.log(self.idle(result=None), self.idle(result=None))
        self.assert_finished()

    def test_nothing_sent_but_refused(self):
        self.home.log(self.idle(result="screen-not-safe", failed_check="busy"))
        self.assert_finished()
        self.home.log(
            *[self.idle(result="screen-not-safe", failed_check=c) for c in ("a", "b", "b")]
        )
        self.assert_finished()

    def test_session_keys_that_python_treats_as_one(self):
        idle = self.idle
        self.home.log(
            idle(ago=500, result="sent", session_id=1),
            idle(ago=400, result="compact-confirmed", session_id=1.0),
            idle(ago=300, result="sent", session_id=True),
            idle(ago=250, result="compact-confirmed", session_id=1),
            idle(ago=200, result="sent", session_id=None),
            idle(ago=190.5, result="compact-confirmed"),
        )
        self.assert_finished()

    def test_even_count_median_and_float_seconds(self):
        idle = self.idle
        rows = []
        for i, gap in enumerate((10, 20.25, 3, 40)):
            rows += [
                idle(ago=1000 - i * 100, result="sent", session_id=str(i)),
                idle(ago=1000 - i * 100 - gap, result="compact-confirmed", session_id=str(i)),
            ]
        self.home.log(*rows)
        self.assert_finished()

    def test_int_seconds(self):
        now = int(self.home.now)
        self.home.log(
            {"ts": now - 50, "hook": "idle-compact", "result": "sent", "session_id": "a"},
            {
                "ts": now - 20,
                "hook": "idle-compact",
                "result": "compact-confirmed",
                "session_id": "a",
            },
        )
        self.assert_finished()

    def test_unhashable_session_crashes(self):
        self.home.log(self.idle(result="sent", session_id=["a"]))
        self.assert_crash()

    def test_unhashable_session_on_other_results_is_fine(self):
        self.home.log(self.idle(result="paused", session_id=["a"]))
        self.assert_finished()

    def test_huge_int_seconds_are_skipped(self):
        big = 10**400
        self.home.log(
            {"ts": big, "hook": "idle-compact", "result": "sent", "session_id": "a"},
            {
                "ts": 3 * big,
                "hook": "idle-compact",
                "result": "compact-confirmed",
                "session_id": "a",
            },
        )
        self.assert_finished()


class TestFuzz(ParityBase):
    """Random log and outcome lines built from the values the report reacts to."""

    def value(self, rng, key):
        if key in FUZZ_NUMBERS and rng.random() < 0.95:
            return rng.choice((0, 1, 7, 250, -3, 2.5, 1e-7))
        if key in ("hook", "result") and rng.random() < 0.9:
            return rng.choice(FUZZ_TEXT)
        pick = rng.random()
        if pick < 0.55:
            return rng.choice(FUZZ_TEXT)
        if pick < 0.75:
            return rng.choice((0, 1, 7, 250, -3, 10**20))
        if pick < 0.9:
            return rng.choice((0.0, 2.5, 1e-7, 1e300))
        return rng.choice((None, True, False))

    def row(self, rng):
        fields = {key: self.value(rng, key) for key in rng.sample(FUZZ_FIELDS, rng.randint(1, 6))}
        return self.home.entry(ago=rng.choice((5, 60, 300, 900, 3000)), **fields)

    def outcome(self, rng):
        return {
            "ts": self.home.now - rng.choice((10, 99, 40 * 86400)),
            "compacted": rng.choice((True, False, None)),
            "tokens": rng.choice((0, 1, 120000, 99999.5)),
            "decision": rng.choice(("worker-error", "regret", None)),
        }

    def test_random_lines(self):
        rng = random.Random(FUZZ_SEED)
        for case in range(FUZZ_CASES):
            with self.subTest(case=case):
                self.home.log(*[self.row(rng) for _ in range(rng.randint(0, 25))])
                self.home.outcomes(*[self.outcome(rng) for _ in range(rng.randint(0, 6))])
                self.assert_same()


@skip_without(BINARY)
@unittest.skipUnless(ON_PY313, "the port follows Python 3.13")
@skip_on_windows("the stub binary is a /bin/sh script, which Windows cannot start")
class TestHandover(unittest.TestCase):
    """The Python script runs the compiled binary first, the way the hook commands do."""

    def setUp(self):
        self.home = Home()

    def tearDown(self):
        shutil.rmtree(self.home.root, ignore_errors=True)

    def python(self, *args, env=None):
        clean_env = {
            "HOME": str(self.home.root),
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            **(env or {}),
        }
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args], capture_output=True, env=clean_env, timeout=60
        )

    def stub(self, body, mode=0o755):
        self.home.binary(BINARY, mode=mode, body="#!/bin/sh\n" + body)

    def test_binary_output_and_status_are_passed_on(self):
        self.stub('echo "stub $*"\nexit 3\n')
        result = self.python("--json", "--days", "2")
        self.assertEqual((result.returncode, result.stdout), (3, b"stub --json --days 2\n"))

    def test_signal_death_reads_as_128_plus_the_signal(self):
        self.stub("kill -TERM $$\n")
        self.assertEqual(self.python().returncode, 143)

    def test_a_binary_that_cannot_start_falls_back_to_python(self):
        for status in (126, 127):
            with self.subTest(status=status):
                self.stub(f"exit {status}\n")
                result = self.python()
                self.assertEqual(result.returncode, 0)
                self.assertIn(b"Health Dashboard", result.stdout)

    def test_switched_off_or_not_executable_runs_python(self):
        self.stub("echo stub\nexit 3\n")
        result = self.python(env={"CTX_GUARD_COMPILED": "off"})
        self.assertIn(b"Health Dashboard", result.stdout)
        self.stub("echo stub\nexit 3\n", mode=0o644)
        self.assertIn(b"Health Dashboard", self.python().stdout)

    def test_exec_failure_falls_back_to_python(self):
        self.home.binary(BINARY, body="not a program")
        result = self.python()
        self.assertEqual(result.returncode, 0)
        self.assertIn(b"Health Dashboard", result.stdout)

    def test_the_real_binary_is_used_when_installed(self):
        real = self.home.root / "real" / BINARY
        real.parent.mkdir()
        shutil.copy(binary_path(BINARY), real)
        marker = self.home.root / "started"
        self.stub(f'echo "$@" > "{marker}"\nexec "{real}" "$@"\n')
        result = self.python("--json", "--days", "2")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(marker.read_text(), "--json --days 2\n")
        self.assertEqual(json.loads(result.stdout)["period"], "last 2 days")


if __name__ == "__main__":
    unittest.main()
