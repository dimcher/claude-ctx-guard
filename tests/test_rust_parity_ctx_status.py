"""The Rust ctx-status must print exactly what the Python hook prints, for the same files.

Hook names in the log are strings or falsy here: Python also counts a number as a hook name, and
the Rust twin prints nothing for one.

Both run from a copy of the installed layout (hooks/ctx-status and bin/ctx-status side by side)
under one temp HOME, so the version lookup sees the same folders. When Python raises it prints
nothing, and the Rust twin must print nothing too. Ages are picked in the middle of a minute or
hour, so the two runs a few milliseconds apart read the same text.
"""

import hashlib
import json
import random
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
    LOCALE_DECODE,
    STATE_REL,
    base_env,
    binary_path,
    decodes_differently,
    same_line_ends,
    skip_without,
)

BINARY = "ctx-status"
COMMAND = {"prompt": "/ctx-status"}
VERBOSE = {"prompt": "/ctx-status --verbose"}
FUZZ_CASES = 250


def install(root):
    (root / "hooks").mkdir(parents=True)
    (root / "bin").mkdir()
    shutil.copy(HOOKS_DIR / BINARY, root / "hooks" / BINARY)
    shutil.copy(binary_path(BINARY), root / "bin" / binary_path(BINARY).name)


def run(command, home, stdin):
    result = subprocess.run(
        command, input=stdin, capture_output=True, env=base_env(home), timeout=30
    )
    return result.returncode, same_line_ends(result.stdout).decode()


def encoded(payload):
    return payload if isinstance(payload, bytes) else json.dumps(payload).encode()


class Layout:
    """A temp install folder and HOME that both hooks read."""

    def __init__(self):
        self.root = Path(tempfile.mkdtemp(prefix="ctx-status-parity-"))
        self.home = self.root / "home"
        self.state = self.home / STATE_REL
        self.state.mkdir(parents=True)
        install(self.root / "app")

    def write(self, relative, content):
        path = self.state / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content if isinstance(content, bytes) else content.encode())

    def signal(self, data, relative="signals/ctxwarn.json"):
        self.write(relative, data if isinstance(data, (str, bytes)) else json.dumps(data))

    def lines(self, name, rows, end="\n"):
        text = "".join((r if isinstance(r, str) else json.dumps(r)) + end for r in rows)
        self.write(name, text)

    def both(self, payload):
        stdin = encoded(payload)
        app = self.root / "app"
        python = run([sys.executable, str(app / "hooks" / BINARY)], self.home, stdin)
        rust = run([str(app / "bin" / binary_path(BINARY).name)], self.home, stdin)
        return python, rust


@skip_without(BINARY)
class ParityBase(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        self.layout = Layout()
        self.now = time.time()

    def tearDown(self):
        shutil.rmtree(self.layout.root, ignore_errors=True)

    def ago(self, seconds):
        return self.now - seconds

    def assert_same(self, payload=COMMAND):
        (python_code, python_out), (rust_code, rust_out) = self.layout.both(payload)
        self.assertEqual(rust_code, 0)
        if python_code != 0:
            self.assertEqual(python_out, "")
        self.assertEqual(rust_out, python_out)
        return python_out

    def assert_printed(self, payload=COMMAND):
        out = self.assert_same(payload)
        self.assertTrue(out.startswith('{"systemMessage": '), out)
        return json.loads(out)["systemMessage"]

    def assert_silent(self, payload=COMMAND):
        self.assertEqual(self.assert_same(payload), "")


class TestRequests(ParityBase):
    def test_other_prompts_print_nothing(self):
        for payload in ({"prompt": "hello"}, {"prompt": ["/ctx-status"]}, ["/ctx-status"], {}):
            self.assert_silent(payload)

    def test_bad_input_prints_nothing(self):
        for payload in (b"", b"not json", b"\xff\xfe", b"[" * 30000):
            self.assert_silent(payload)

    def test_command_after_python_whitespace_is_answered(self):
        self.assert_printed({"prompt": "\u001f　 /ctx-status   "})

    def test_no_files_at_all(self):
        message = self.assert_printed()
        self.assertIn("no data for this session yet", message)
        self.assertIn("**claude-ctx-guard unknown**", message)

    def test_a_longer_word_is_not_the_command(self):
        for prompt in ("/ctx-statusfoo", "/ctx-status-x --verbose", "say /ctx-status"):
            with self.subTest(prompt=prompt):
                self.assert_silent({"prompt": prompt})

    def test_verbose_is_a_word_after_the_command(self):
        self.layout.lines("log.jsonl", [{"hook": "a"}])
        self.assertNotIn("Per-hook", self.assert_printed({"prompt": "/ctx-status x--verbose"}))
        self.assertIn("Per-hook", self.assert_printed({"prompt": "/ctx-status\u3000--verbose"}))


class TestVersion(ParityBase):
    def test_version_file_is_read_and_stripped(self):
        (self.layout.root / "app" / "VERSION").write_bytes(b"  v1.2.3\r\n")
        self.assertIn("claude-ctx-guard v1.2.3**", self.assert_printed())

    def test_version_file_that_is_not_text_or_is_blank_is_skipped(self):
        for content in (b"\xff", b" \r\n"):
            with self.subTest(content=content):
                if decodes_differently(content):
                    self.skipTest(LOCALE_DECODE)
                (self.layout.root / "app" / "VERSION").write_bytes(content)
                self.assertIn("**claude-ctx-guard unknown**", self.assert_printed())

    def test_git_describe_is_used_until_a_version_file_exists(self):
        app = self.layout.root / "app"
        git = [
            "git",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-C",
            str(app),
        ]
        subprocess.run([*git[:1], "init", "-q", str(app)], check=True)
        subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "x"], check=True)
        subprocess.run([*git, "tag", "v9.9.9"], check=True)
        self.assertIn("claude-ctx-guard v9.9.9**", self.assert_printed())
        (app / "VERSION").write_text("v1.0.0\n", encoding="utf-8", newline="\n")
        self.assertIn("claude-ctx-guard v1.0.0**", self.assert_printed())


class TestSignals(ParityBase):
    def test_fresh_shared_signal(self):
        ts = self.now + 100
        self.layout.signal(
            {"tokens": 123456, "compactions": 2, "growth": {"rate_per_turn": 812.7}, "ts": ts}
        )
        message = self.assert_printed()
        self.assertIn("Context: 123k tokens (+~812/turn)", message)

    def test_session_signal_wins_over_shared(self):
        self.layout.signal({"tokens": 1000, "ts": self.ago(150)})
        self.layout.signal({"tokens": 9000, "ts": self.ago(150)}, "signals/sessions/s_1.json")
        message = self.assert_printed({**COMMAND, "session_id": "s 1"})
        self.assertIn("Context: 9k tokens", message)

    def test_transcript_path_names_the_session_file(self):
        key = hashlib.md5(b"/t/x.jsonl").hexdigest()
        self.layout.signal({"tokens": 7000, "ts": self.ago(7230)}, f"signals/sessions/{key}.json")
        message = self.assert_printed({**COMMAND, "transcript_path": "/t/x.jsonl"})
        self.assertIn("Context: 7k tokens", message)

    def test_stale_and_odd_values(self):
        cases = [
            {"tokens": 12345.0, "growth": {"rate_per_turn": " 1_5 "}, "ts": self.ago(7230)},
            {"tokens": True, "compactions": None, "ts": self.ago(150.5)},
            {"tokens": None, "compactions": [1, "a"], "ts": 0},
            {"tokens": -1, "compactions": {"a": "it's"}, "ts": True},
            {"tokens": float("nan"), "growth": {"rate_per_turn": False}, "ts": float("inf")},
            {"tokens": 1e300, "growth": {"rate_per_turn": "0"}},
        ]
        for data in cases:
            with self.subTest(data=data):
                self.layout.signal(data)
                self.assert_printed()

    def test_signal_that_does_not_parse_reads_as_none(self):
        for content in (b"", b"{", b"\xff", b"\xef\xbb\xbf{}"):
            with self.subTest(content=content):
                self.layout.signal(content)
                self.assertIn("no data for this session yet", self.assert_printed())

    def test_a_session_without_its_own_file_does_not_show_another_sessions_numbers(self):
        self.layout.signal({"tokens": 99000, "ts": self.ago(150)})
        for payload in (
            {**COMMAND, "session_id": "s1"},
            {**COMMAND, "transcript_path": "/t/y.jsonl"},
        ):
            with self.subTest(payload=payload):
                message = self.assert_printed(payload)
                self.assertIn("no data for this session yet", message)
                self.assertNotIn("99k", message)

    def test_a_signal_that_is_not_an_object_is_no_data(self):
        for data in ([], None, 5, "x"):
            with self.subTest(data=data):
                self.layout.signal(json.dumps(data))
                self.assertIn("no data for this session yet", self.assert_printed())

    def test_a_growth_that_is_not_an_object_is_a_zero_rate(self):
        for growth in (None, [1], "fast"):
            with self.subTest(growth=growth):
                self.layout.signal({"tokens": 5000, "growth": growth, "ts": self.ago(150)})
                message = self.assert_printed()
                self.assertIn("Context: 5k tokens", message)
                self.assertNotIn("/turn", message)

    def test_values_python_cannot_handle_print_nothing(self):
        cases = [
            {"tokens": "5"},
            {"tokens": 5, "growth": {"rate_per_turn": [1]}},
            {"tokens": 5, "growth": {"rate_per_turn": "1.5"}},
            {"ts": "now"},
            {"ts": float("-inf")},
            {"tokens": 5, "growth": {"rate_per_turn": float("nan")}},
        ]
        for data in cases:
            with self.subTest(data=data):
                self.layout.signal(data)
                self.assert_silent()


class TestLogAndOutcomes(ParityBase):
    def outcomes(self):
        old = self.ago(7230)
        return [
            {
                "hook": "idle-compact",
                "compacted": True,
                "tokens": 180000,
                "post_tokens": 42000,
                "ts": old,
            },
            {"hook": "idle-compact", "decision": "worker-lost", "ts": old, "tokens": 1},
            {"decision": "worker-error", "ts": int(old)},
            {"decision": {"why": ["a", 1.5, None]}, "tokens": [1]},
            {"hook": "other"},
            "not json",
            "",
            {"hook": "idle-compact", "compacted": 0, "decision": "idle", "ts": 0},
        ]

    def log(self):
        rows = [{"hook": "bash-budget", "result": "error"}] * 3 + [{"hook": "bash-budget"}] * 4
        rows += [
            {"hook": "ctxwarn", "result": "ok"},
            {"hook": "ünïcode"},
            {"hook": ""},
            {"hook": None},
        ]
        return rows + ["garbage", {"result": "error"}]

    def test_verbose_report(self):
        self.layout.signal({"tokens": 50000, "compactions": 1, "ts": self.ago(150)})
        self.layout.lines("log.jsonl", self.log())
        self.layout.lines("session-outcomes.jsonl", self.outcomes())
        message = self.assert_printed(VERBOSE)
        self.assertIn("**Per-hook (last 200 invocations):**", message)

    def test_a_regret_record_is_not_counted_as_a_decision(self):
        sent = {"hook": "idle-compact", "compacted": True, "decision": "sent", "ts": self.ago(60)}
        self.layout.lines("session-outcomes.jsonl", [sent])
        before = self.assert_printed()
        self.layout.lines("session-outcomes.jsonl", [sent, {**sent, "decision": "regret"}])
        self.assertEqual(self.assert_printed(), before)

    def test_short_report_shows_idle_problems(self):
        self.layout.lines("session-outcomes.jsonl", self.outcomes())
        self.assertIn("Idle-compact:", self.assert_printed())

    def test_windows_and_line_ends(self):
        rows = [{"hook": f"h{n % 7}", "result": "error" if n % 3 else "ok"} for n in range(450)]
        for end in ("\n", "\r\n", "\r"):
            with self.subTest(end=end):
                self.layout.lines("log.jsonl", rows, end)
                self.layout.lines("session-outcomes.jsonl", self.outcomes() * 20, end)
                self.assert_printed(VERBOSE)

    def test_unreadable_outcomes_in_verbose(self):
        (self.layout.state / "session-outcomes.jsonl").mkdir()
        self.assertIn("Could not read session-outcomes.jsonl", self.assert_printed(VERBOSE))

    def test_no_decisions_recorded(self):
        self.layout.lines("session-outcomes.jsonl", [{"hook": "x"}])
        self.assertIn("No recent idle-compact decisions recorded", self.assert_printed(VERBOSE))

    def test_lines_python_cannot_handle_print_nothing(self):
        cases = [
            ("log.jsonl", b'{"hook": "a"}\n\xff\n'),
            ("log.jsonl", b'{"hook": ["a"]}\n'),
            ("log.jsonl", b"[" * 30000 + b"\n"),
            ("session-outcomes.jsonl", b"\xc3\n"),
            (
                "session-outcomes.jsonl",
                b'{"compacted": 1, "tokens": "a", "post_tokens": "b", "ts": 1}\n',
            ),
        ]
        for name, content in cases:
            with self.subTest(name=name, content=content[:40]):
                if decodes_differently(content):
                    self.skipTest(LOCALE_DECODE)
                self.layout.write(name, content)
                self.assert_silent()
                (self.layout.state / name).unlink()

    def test_a_bad_line_outside_the_window_is_never_read(self):
        self.layout.lines("log.jsonl", ["[1]"] + [{"hook": "a"}] * 200)
        compact = {"compacted": True, "tokens": 9000, "post_tokens": 3000, "ts": self.ago(7230)}
        self.layout.lines("session-outcomes.jsonl", ["[1]"] + [{"decision": "x"}] * 60 + [compact])
        self.assertIn("Last compact: 2h ago", self.assert_printed())

    def test_lines_that_are_not_objects_are_skipped(self):
        rows = ["[1]", "5", "null", '"text"']
        compact = {"compacted": True, "tokens": 9000, "post_tokens": 3000, "ts": self.ago(7230)}
        self.layout.lines("log.jsonl", rows + [{"hook": "a", "result": "error"}] * 3)
        self.layout.lines("session-outcomes.jsonl", [compact] + rows + [{"decision": "x"}])
        message = self.assert_printed(VERBOSE)
        self.assertIn("Hooks: a (3/3) have errors", message)
        self.assertIn("Last compact: 2h ago", message)
        self.assertIn("x (tokens=?)", message)


def fuzz_values(now):
    return [
        0,
        1,
        -1,
        7,
        12345,
        180000,
        2**62,
        1.5,
        -0.0,
        99999.9,
        1e20,
        True,
        False,
        None,
        "",
        "x",
        " 7 ",
        "1_0",
        "-03",
        [],
        [1, "b"],
        {},
        {"k": 'it\'s "q"'},
        float("nan"),
        float("inf"),
        float("-inf"),
        now - 150.5,
        now - 7230,
        now + 99,
        int(now - 7230),
    ]


def fuzz_row(rng, values):
    keys = ["hook", "decision", "compacted", "tokens", "post_tokens", "ts", "result"]
    picks = {
        "hook": ["idle-compact", "bash-budget", "", None, "ctxwarn", 0, False, []],
        "decision": ["worker-lost", "worker-error", "worker-error-after-send", "idle", None, 3],
        "result": ["error", "ok", None],
    }
    row = {}
    for key in rng.sample(keys, rng.randint(0, len(keys))):
        pool = picks.get(key, values)
        row[key] = rng.choice(pool)
    if rng.random() < 0.02:
        return rng.choice(["[1]", "5", "not json", ""])
    return row


def fuzz_signal(rng, values):
    data = {
        key: rng.choice(values) for key in ("tokens", "compactions", "ts") if rng.random() < 0.8
    }
    if rng.random() < 0.8:
        data["growth"] = {"rate_per_turn": rng.choice(values)}
    return data


@skip_without(BINARY)
class TestSeededFuzz(unittest.TestCase):
    maxDiff = None

    def test_random_files_print_the_same(self):
        rng = random.Random(20261215)
        layout = Layout()
        try:
            for case in range(FUZZ_CASES):
                values = fuzz_values(time.time())
                layout.signal(fuzz_signal(rng, values))
                layout.lines(
                    "log.jsonl", [fuzz_row(rng, values) for _ in range(rng.randint(0, 12))]
                )
                rows = [fuzz_row(rng, values) for _ in range(rng.randint(0, 12))]
                layout.lines("session-outcomes.jsonl", rows)
                payload = VERBOSE if rng.random() < 0.5 else COMMAND
                (python_code, python_out), (rust_code, rust_out) = layout.both(payload)
                with self.subTest(case=case):
                    self.assertEqual(rust_code, 0)
                    self.assertEqual(rust_out, python_out)
        finally:
            shutil.rmtree(layout.root, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
