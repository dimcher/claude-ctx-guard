"""The Rust claude-ctx-guard-config must print and write exactly what the Python tool does.

Each case runs both sides from the same start: a fresh temp HOME with the same config.json and
calibrated_thresholds.json, the same env, the same stdin and the same working folder. The Rust
binary runs with the Python script's path as argv[0], as the hand-over in the script passes it.
Exit code, stdout, stderr and every file in the state folder must match. When Python crashes,
only the last traceback line is compared, and mkstemp's random names are masked.
"""

import json
import os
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
    WINDOWS_ERROR_TEXT,
    WINDOWS_RECURSION,
    binary_path,
    same_line_ends,
    skip_on_windows,
    skip_without,
    utf8_python_env,
    windows_env,
)

BINARY = "claude-ctx-guard-config"
SCRIPT = HOOKS_DIR / BINARY
TEMP_NAME = re.compile(r"tmp[a-z0-9_]{8}\.tmp")
OS_ERROR_TEXT = re.compile(r"\[(WinError|Errno) \d+\]")
KEYS = (
    "idle_compact_tokens",
    "idle_compact_ceiling",
    "idle_compact_cache_ratio",
    "idle_compact_wait",
)
ENV_NAMES = (
    "IDLE_COMPACT_TOKENS",
    "IDLE_COMPACT_CEILING",
    "IDLE_COMPACT_CACHE_RATIO",
    "IDLE_COMPACT_WAIT",
)


def nested(total, key="deep"):
    """A config whose nesting holds `total` containers, the outer dict included."""
    return '{"%s": %s%s}' % (key, "[" * (total - 1), "]" * (total - 1))


def clean_env(home, extra):
    env = {k: v for k, v in os.environ.items() if k not in ENV_NAMES}
    env.update({"HOME": str(home), "CTX_GUARD_COMPILED": "off"})
    env.update(windows_env(home))
    env.update(utf8_python_env())
    env.update(extra or {})
    return env


def last_line_if_crashed(stderr):
    if stderr.startswith("Traceback"):
        return stderr.rstrip("\n").rsplit("\n", 1)[-1]
    return stderr


def home_spellings(home):
    """The home as written in text and as Python's repr() writes it inside an error."""
    text = str(home)
    return sorted({text, text.replace("\\", "\\\\")}, key=len, reverse=True)


def masked(output, home):
    text = same_line_ends(output).decode(errors="replace")
    for spelling in home_spellings(home):
        text = text.replace(spelling, "<HOME>")
    return TEMP_NAME.sub("<TMP>", text)


def file_bytes(path, home):
    return same_line_ends(path.read_bytes()).replace(home, b"<HOME>")


def snapshot(state, home):
    if not state.exists():
        return None
    if not state.is_dir():
        return ("file", same_line_ends(state.read_bytes()))
    files = {}
    for path in sorted(state.rglob("*")):
        rel = TEMP_NAME.sub("<TMP>", path.relative_to(state).as_posix())
        files[rel] = None if path.is_dir() else file_bytes(path, home)
    return files


class Case:
    """One start state: files under the state folder, env, stdin, cwd and HOME spelling."""

    def __init__(
        self, args, config=None, calibrated=None, env=None, stdin="", setup=None, home_suffix=""
    ):
        self.args = args
        self.config = config
        self.calibrated = calibrated
        self.env = env
        self.stdin = stdin
        self.setup = setup
        self.home_suffix = home_suffix

    def prepare(self, root, cwd):
        home = root / "home"
        state = home / STATE_REL
        state.mkdir(parents=True)
        if self.config is not None:
            data = self.config if isinstance(self.config, bytes) else self.config.encode()
            (state / "config.json").write_bytes(data)
        if self.calibrated is not None:
            text = self.calibrated.replace("<CWD>", str(cwd))
            (state / "calibrated_thresholds.json").write_text(text)
        if self.setup:
            self.setup(home, state)
        return home, state

    def run(self, command, executable, cwd):
        root = Path(tempfile.mkdtemp(prefix="cfg-parity-"))
        try:
            home, state = self.prepare(root, cwd)
            home_text = str(home) + self.home_suffix
            result = subprocess.run(
                [*command, *self.args],
                executable=executable,
                input=self.stdin.encode() if isinstance(self.stdin, str) else self.stdin,
                capture_output=True,
                env=clean_env(home_text, self.env),
                cwd=cwd,
                timeout=60,
            )
            return (
                result.returncode,
                masked(result.stdout, home),
                last_line_if_crashed(masked(result.stderr, home)),
                snapshot(state, str(home).encode()),
            )
        finally:
            for path in root.rglob("*"):
                if path.is_dir() and not os.access(path, os.W_OK):
                    path.chmod(0o755)
            shutil.rmtree(root, ignore_errors=True)


def without_stderr(outcome):
    returncode, stdout, _, files = outcome
    return returncode, stdout, files


def can_make_folders_read_only():
    """Root writes through mode bits, and Windows ignores them on a folder."""
    return not ON_WINDOWS and os.geteuid() != 0


FIXED_NOW = time.time()


def made_index(state, tokenizer=None):
    sys.path.insert(0, str(HOOKS_DIR))
    import ctx_guard_recall

    conn = ctx_guard_recall.open_db(str(state / "recall.db"), tokenizer)
    for key, text in (
        ("k1", "the quokka sanctuary opens at dawn near the harbour"),
        ("k2", "quokka feeding schedule moves to noon during the dry season"),
        ("k3", "Caf\u00e9 r\u00e9sum\u00e9 na\u00efve fa\u00e7ade notes"),
    ):
        entries = ctx_guard_recall.chunk_entries("transcript", "assistant", text)
        ctx_guard_recall.index_once(conn, "sess-0001-abcdef", key, entries, ts=FIXED_NOW)
    conn.commit()
    conn.close()


def indexed(home, state):
    made_index(state)


def hostile_index(home, state):
    sys.path.insert(0, str(HOOKS_DIR))
    import ctx_guard_recall

    conn = ctx_guard_recall.open_db(str(state / "recall.db"))
    entries = [("tr\x1b[31m\u202eansc", "as\x07sis\u200btant", "the quokka sanctuary note")]
    ctx_guard_recall.index_once(conn, "se\x1b[2Jss-\u202e0001", "k1", entries, ts=FIXED_NOW)
    conn.commit()
    conn.close()


def compiled_recall_installed(home, state):
    name = "recall.exe" if ON_WINDOWS else "recall"
    folder = home / ".claude" / "scripts" / "bin"
    folder.mkdir(parents=True)
    (folder / name).write_text("")


def trigram_index(home, state):
    made_index(state, "trigram")


def corrupt_index(home, state):
    (state / "recall.db").write_bytes(b"not a database" * 50)


def log_rows(now):
    base = {"hook": "recall", "session_id": "sess-0001-abcdef"}
    return [
        {**base, "event": "recall_index", "chunks": 5, "redactions": 2, "ts": now},
        {**base, "event": "recall_inject", "chars": 1203, "snippets": 2, "ts": now - 100},
        {**base, "event": "recall_miss", "ts": now - 200},
        {**base, "event": "recall_error", "stage": "index", "ts": now - 300},
        {
            **base,
            "session_id": "other-session-xyz",
            "event": "recall_inject",
            "chars": 800,
            "ts": now,
        },
        {
            **base,
            "session_id": "other-session-xyz",
            "event": "recall_index",
            "chunks": 1,
            "ts": now - 40 * 86400,
        },
        {"hook": "ctxwarn", "event": "recall_index", "ts": now},
    ]


def write_log(state, lines):
    (state / "log.jsonl").write_text("\n".join(lines) + "\n", encoding="utf-8")


def with_log(home, state):
    write_log(state, [json.dumps(row) for row in log_rows(FIXED_NOW)])


def odd_log(home, state):
    now = FIXED_NOW
    rows = [
        json.dumps(
            {"hook": "recall", "event": "recall_inject", "chars": 10.5, "session_id": 7, "ts": now}
        ),
        json.dumps(
            {
                "hook": "recall",
                "event": "recall_index",
                "chunks": True,
                "redactions": "x",
                "ts": now,
            }
        ),
        json.dumps({"hook": "recall", "event": "recall_miss", "session_id": None, "ts": "now"}),
        '{"hook": "recall", "event": "recall_miss", "ts": %s, "ts": %s}' % (now, now - 5),
        json.dumps(
            {"hook": "recall", "event": "recall_inject", "chars": 3, "session_id": ["a"], "ts": now}
        ),
        json.dumps({"hook": "recall", "event": 5, "ts": now}),
        json.dumps({"hook": "recall", "event": ["recall_miss"], "ts": now}),
        json.dumps({"hook": "recall", "event": {"recall_miss": 1}, "ts": now}),
        "not json",
        "[1]",
        "",
        '{"hook": "recall", "event": "recall_error", "ts": 1e999}',
        '{"hook": "recall", "event": "recall_error", "ts": NaN}',
    ]
    write_log(state, rows)


@skip_without(BINARY)
class ConfigParity(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cwd = Path(tempfile.mkdtemp(prefix="cfg-parity-cwd-")).resolve()

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.cwd, ignore_errors=True)

    def same(self, case):
        python = case.run([sys.executable, str(SCRIPT)], sys.executable, self.cwd)
        rust = case.run([str(SCRIPT)], str(binary_path(BINARY)), self.cwd)
        if ON_WINDOWS and OS_ERROR_TEXT.search(python[2]):
            self.assertEqual(without_stderr(python), without_stderr(rust))
            self.skipTest(f"OSError text in stderr: {WINDOWS_ERROR_TEXT}")
        self.assertEqual(python, rust)
        return python

    def cases(self, cases):
        for case in cases:
            with self.subTest(args=case.args, config=case.config, env=case.env, stdin=case.stdin):
                self.same(case)

    def test_usage_and_unknown_command(self):
        self.cases(
            [
                Case([]),
                Case(["bogus"]),
                Case(["SHOW"]),
                Case(["set"]),
                Case(["set", "idle_compact_wait"]),
                Case(["set", "a", "b", "c"]),
                Case(["preset"]),
                Case(["preset", "a", "b"]),
            ]
        )

    def test_show_sources(self):
        good_env = dict(zip(ENV_NAMES, (" 7_0000 ", "+130000", "0.5", "45")))
        self.cases(
            [
                Case(["show"]),
                Case(["show", "extra"]),
                Case(["show"], env=good_env),
                Case(["show"], env=dict(zip(ENV_NAMES, ("1e5", "abc", "nan", "")))),
                Case(
                    ["show"],
                    env={"IDLE_COMPACT_CACHE_RATIO": "-inf", "IDLE_COMPACT_TOKENS": "1" * 40},
                ),
                Case(
                    ["show"], env={"IDLE_COMPACT_TOKENS": "1" * 4301, "IDLE_COMPACT_WAIT": "1__0"}
                ),
                Case(["show"], home_suffix="/"),
            ]
        )

    def test_show_reads_config_json_like_python(self):
        configs = [
            '{"idle_compact_tokens": 70000, "idle_compact_wait": 65.9, "idle_compact_cache_ratio": 1}',
            '{"idle_compact_tokens": true, "idle_compact_ceiling": "130000", "idle_compact_wait": null}',
            '{"idle_compact_tokens": 5, "idle_compact_ceiling": 1e400, "idle_compact_cache_ratio": NaN}',
            '{"idle_compact_tokens": %s, "idle_compact_cache_ratio": %s}' % ("9" * 400, "9" * 400),
            '{"idle_compact_tokens": %s}' % ("1" * 4301),
            '{"idle_compact_tokens": 70000, "idle_compact_tokens": 80000}',
            '{"idle_compact_cache_ratio": -0.0, "idle_compact_wait": 3600.0}',
            "[1, 2]",
            "not json",
            "",
            "﻿{}",
            b'{"idle_compact_wait": 99, "x": "\xff"}',
        ]
        self.cases([Case(["show"], config=text) for text in configs])

    @unittest.skipIf(ON_WINDOWS, WINDOWS_RECURSION)
    def test_show_stops_at_the_json_nesting_limit(self):
        self.cases([Case(["show"], config=nested(total)) for total in (9998, 9999)])

    def test_show_reads_calibrated_for_this_folder(self):
        calibrated = [
            '{"<CWD>": {"compact_threshold": 5, "ceiling": 900000}}',
            '{"<CWD>": {"compact_threshold": 75000.8, "ceiling": true}}',
            '{"<CWD>": {"compact_threshold": NaN, "ceiling": "x"}}',
            '{"<CWD>": [1], "other": {"compact_threshold": 70000}}',
            '{"elsewhere": {"compact_threshold": 70000}}',
            "[]",
        ]
        self.cases([Case(["show"], calibrated=text) for text in calibrated])
        self.cases(
            [
                Case(["set", "idle_compact_wait", "60"], calibrated=calibrated[0]),
                Case(["set", "idle_compact_ceiling", "5"], calibrated=calibrated[0]),
            ]
        )

    def test_set_validates(self):
        self.cases(
            [
                Case(["set", "idle_compact_tokens", "70000"]),
                Case(["set", "idle_compact_tokens", " 7_0000 "]),
                Case(["set", "idle_compact_tokens", "70000.0"]),
                Case(["set", "idle_compact_tokens", "5"]),
                Case(["set", "idle_compact_tokens", "-" + "9" * 30]),
                Case(["set", "idle_compact_ceiling", "9" * 30]),
                Case(["set", "idle_compact_cache_ratio", "0.5"]),
                Case(["set", "idle_compact_cache_ratio", "1e-3"]),
                Case(["set", "idle_compact_cache_ratio", "2"]),
                Case(["set", "idle_compact_cache_ratio", "-1"]),
                Case(["set", "idle_compact_cache_ratio", "nan"]),
                Case(["set", "idle_compact_cache_ratio", "inf"]),
                Case(["set", "idle_compact_cache_ratio", "half"]),
                Case(["set", "idle_compact_wait", ""]),
                Case(["set", "nope", "1"]),
                Case(["set", "idle_compact_wait", "60"], env={"IDLE_COMPACT_WAIT": "90"}),
            ]
        )

    def test_set_keeps_the_rest_of_config_json(self):
        configs = [
            '{"b": 1, "idle_compact_wait": 99, "a": [1, {"x": null}]}',
            '{"name": "caf\\u00e9 \\ud83d\\ude00 \\ud800", "\\udc00": true}',
            '{"f": 1.5e300, "g": -0.0, "h": 1E5, "big": %s}' % ("7" * 50),
            '{"idle_compact_wait": 99, "idle_compact_wait": 100}',
            '"just a string"',
            "{broken",
            nested(993, "x"),
            nested(994, "x"),
            nested(995, "x"),
        ]
        self.cases([Case(["set", "idle_compact_wait", "60"], config=text) for text in configs])

    def test_a_broken_config_json_is_refused_and_left_as_it_was(self):
        commands = (["set", "idle_compact_wait", "60"], ["preset", "balanced"], ["reset"])
        for args in commands:
            for text in ("{broken", '{"idle_compact_wait": 99,}', "[1]"):
                with self.subTest(args=args, config=text):
                    code, _, _, files = self.same(Case(args, config=text, stdin="y\n"))
                    self.assertNotEqual(code, 0)
                    self.assertIn(text.encode(), str(files).encode())

    def test_a_blank_config_json_is_treated_as_missing(self):
        for text in ("", " \n"):
            with self.subTest(config=text):
                code = self.same(Case(["set", "idle_compact_wait", "60"], config=text))[0]
                self.assertEqual(code, 0)

    def test_nan_is_never_saved(self):
        for raw in ("nan", "NaN", "-nan"):
            with self.subTest(raw):
                code, _, _, files = self.same(Case(["set", "idle_compact_cache_ratio", raw]))
                self.assertNotEqual(code, 0)
                self.assertNotIn("NaN", str(files))

    def test_set_warns_when_threshold_is_not_below_ceiling(self):
        configs = [
            '{"idle_compact_ceiling": 50000}',
            '{"idle_compact_ceiling": "50000"}',
            '{"idle_compact_ceiling": " 5_0000 "}',
            '{"idle_compact_ceiling": true}',
            '{"idle_compact_ceiling": 50000.9}',
            '{"idle_compact_ceiling": NaN}',
            '{"idle_compact_ceiling": [1]}',
            '{"idle_compact_ceiling": null}',
            '{"idle_compact_ceiling": "abc"}',
            '{"idle_compact_ceiling": Infinity}',
        ]
        self.cases([Case(["set", "idle_compact_tokens", "60000"], config=text) for text in configs])
        self.cases(
            [
                Case(
                    ["set", "idle_compact_ceiling", "20000"],
                    config='{"idle_compact_tokens": -Infinity}',
                ),
                Case(
                    ["set", "idle_compact_ceiling", "20000"], config='{"idle_compact_tokens": "x"}'
                ),
            ]
        )

    def test_save_failures(self):
        def state_is_file(home, state):
            shutil.rmtree(state)
            state.write_text("not a folder")

        def claude_is_file(home, state):
            shutil.rmtree(home / ".claude")
            (home / ".claude").write_text("not a folder")

        def config_is_dir(home, state):
            config = state / "config.json"
            if config.exists():
                config.unlink()
            config.mkdir()

        def read_only(home, state):
            state.chmod(0o555)

        def no_state(home, state):
            shutil.rmtree(home / ".claude")

        setups = [state_is_file, claude_is_file, config_is_dir, no_state]
        if can_make_folders_read_only():
            setups.append(read_only)
        for setup in setups:
            self.cases(
                [
                    Case(["set", "idle_compact_wait", "60"], setup=setup),
                    Case(["preset", "balanced"], setup=setup),
                    Case(["reset"], config='{"a": 1}', stdin="y\n", setup=setup),
                ]
            )

    def test_reset(self):
        self.cases(
            [
                Case(["reset"]),
                Case(["reset"], config="{}"),
                Case(["reset"], config='{"b": 1, "a": 2}', stdin="y\n"),
                Case(["reset"], config='{"b": 1, "a": 2}', stdin="YES\r\n"),
                Case(["reset"], config='{"b": 1, "a": 2}', stdin="Y"),
                Case(["reset"], config='{"b": 1, "a": 2}', stdin=" y\n"),
                Case(["reset"], config='{"b": 1, "a": 2}', stdin="n\n"),
                Case(["reset"], config='{"b": 1, "a": 2}', stdin="\n"),
                Case(["reset"], config='{"b": 1, "a": 2}', stdin=""),
                Case(["reset", "idle_compact_wait"], config='{"idle_compact_wait": 99, "z": 1}'),
                Case(["reset", "idle_compact_wait"], config='{"z": 1}'),
                Case(["reset", "z"], config='{"z": 1, "y": 2}'),
                Case(["reset", "z", "more"], config='{"z": 1}'),
                Case(
                    ["reset", "idle_compact_wait"],
                    config='{"idle_compact_wait": 99}',
                    env={"IDLE_COMPACT_WAIT": "77"},
                ),
                Case(
                    ["reset", "idle_compact_wait"],
                    config='{"idle_compact_wait": 1, "x": %s}' % nested(994)[9:-1],
                ),
                Case(
                    ["reset", "idle_compact_wait"],
                    config='{"idle_compact_wait": 1, "x": %s}' % nested(995)[9:-1],
                ),
                Case(["reset"], config=nested(9999)),
            ]
        )

    def test_preset(self):
        self.cases(
            [
                Case(["preset", name], config=config)
                for name in ("conservative", "balanced", "aggressive", "AGGRESSIVE", "turbo")
                for config in (None, '{"z": 1, "idle_compact_wait": 5}')
            ]
        )
        self.cases(
            [
                Case(["preset", "balanced"], config=nested(994, "x")),
                Case(["preset", "balanced"], config=nested(995, "x")),
            ]
        )

    def test_recall_search(self):
        self.cases(
            [
                Case(["recall", "search"]),
                Case(["recall", "search", "quokka"]),
                Case(["recall", "search", "quokka", "sanctuary"], setup=indexed),
                Case(["recall", "search", "quokka"], setup=indexed),
                Case(["recall", "search", "zzzz"], setup=indexed),
                Case(["recall", "search", "quokka", "dawn", "--all"], setup=indexed),
                Case(["recall", "search", "quokka", "--limit", "1"], setup=indexed),
                Case(["recall", "search", "--limit=1", "quokka"], setup=indexed),
                Case(["recall", "search", "--li", "0", "quokka"], setup=indexed),
                Case(["recall", "search", "--limit", "-3", "quokka"], setup=indexed),
                Case(["recall", "search", "--limit", " 2_0 ", "quokka"], setup=indexed),
                Case(["recall", "search", "quokka", "--limit", "x"], setup=indexed),
                Case(["recall", "search", "quokka", "--limit"], setup=indexed),
                Case(
                    ["recall", "search", "quokka", "--limit", "99999999999999999999"], setup=indexed
                ),
                Case(["recall", "search", "--all"], setup=indexed),
                Case(["recall", "search", "quokka", "--all", "extra"], setup=indexed),
                Case(["recall", "search", "quokka", "--nope"], setup=indexed),
                Case(["recall", "search", "--all=1", "quokka"], setup=indexed),
                Case(["recall", "search", "--", "--all", "quokka"], setup=indexed),
                Case(["recall", "search", "-5", "quokka"], setup=indexed),
                Case(["recall", "search", "-h"]),
                Case(["recall", "search", "quokka"], setup=indexed, env={"COLUMNS": "200"}),
                Case(["recall", "search", "quokka", "--limit", "x"], env={"COLUMNS": "200"}),
                Case(["recall", "search", "quokka", "--limit", "x"], env={"COLUMNS": "30"}),
                Case(["recall", "search", "quokka", "--limit", "x"], env={"COLUMNS": "120"}),
                Case(["recall", "search", "quokka"], setup=corrupt_index),
                Case(["recall", "search", "cafe"], setup=trigram_index),
                Case(["recall", "search", "quokka"], setup=hostile_index),
            ]
        )

    def test_recall_report(self):
        self.cases(
            [
                Case(["recall", "report"]),
                Case(["recall", "report"], setup=with_log),
                Case(["recall", "report", "--days", "30"], setup=with_log),
                Case(["recall", "report", "--days=0"], setup=with_log),
                Case(["recall", "report", "--da", "-4"], setup=with_log),
                Case(["recall", "report", "--days", "x"], setup=with_log),
                Case(["recall", "report", "--days"], setup=with_log),
                Case(["recall", "report", "extra"], setup=with_log),
                Case(["recall", "report", "-h"]),
                Case(["recall", "report"], setup=odd_log),
                Case(["recall", "report", "--days", "99999999999"], setup=odd_log),
            ]
        )

    def test_recall_purge(self):
        def leftovers(home, state):
            (state / "recall.db").write_text("x")
            (state / "recall.db-wal").write_text("x")
            (state / "recall-state").mkdir()
            (state / "recall-state" / "s1.json").write_text("{}")

        self.cases(
            [
                Case(["recall", "purge"]),
                Case(["recall", "purge"], setup=leftovers),
                Case(["recall", "purge"], setup=leftovers, config='{"recall_enabled": 1}'),
                Case(["recall"]),
                Case(["recall", "wipe"]),
                Case(["recall", "purge", "now"]),
            ]
        )

    def test_choice_keys(self):
        self.cases(
            [
                Case(["show"], env={"RECALL_TOKENIZER": "trigram", "RECALL_SCOPE": "project"}),
                Case(["show"], env={"RECALL_TOKENIZER": "Trigram", "RECALL_SCOPE": ""}),
                Case(["show"], config='{"recall_tokenizer": "trigram", "recall_scope": "project"}'),
                Case(["show"], config='{"recall_tokenizer": "bogus", "recall_scope": 1}'),
                Case(["set", "recall_tokenizer", "trigram"]),
                Case(["set", "recall_scope", "project"], config='{"recall_enabled": 1}'),
                Case(["set", "recall_tokenizer", "Trigram"]),
                Case(["set", "recall_scope", ""]),
                Case(["reset", "recall_scope"], config='{"recall_scope": "project"}'),
                Case(["reset", "recall_tokenizer"]),
                Case(["set", "nope", "1"]),
            ]
        )

    def test_vector_keys(self):
        self.cases(
            [
                Case(["show"], env={"RECALL_VECTORS": "1", "RECALL_VECTOR_MODEL": "org/model-x"}),
                Case(["show"], env={"RECALL_VECTORS": "2", "RECALL_VECTOR_MODEL": "bad name"}),
                Case(["show"], env={"RECALL_VECTOR_MODEL": ""}),
                Case(["show"], config='{"recall_vectors": 1, "recall_vector_model": "a/b.c_d-1"}'),
                Case(["show"], config='{"recall_vectors": 5, "recall_vector_model": 3}'),
                Case(["show"], config='{"recall_vector_model": "no good"}'),
                Case(["set", "recall_vectors", "1"]),
                Case(
                    ["set", "recall_vectors", "1"],
                    setup=compiled_recall_installed,
                    env={"CTX_GUARD_COMPILED": ""},
                ),
                Case(["set", "recall_vectors", "1"], setup=compiled_recall_installed),
                Case(
                    ["set", "recall_vectors", "0"],
                    setup=compiled_recall_installed,
                    env={"CTX_GUARD_COMPILED": ""},
                ),
                Case(["set", "recall_vectors", "2"]),
                Case(["set", "recall_vector_model", "org/model-x"]),
                Case(["set", "recall_vector_model", "bad name"]),
                Case(["set", "recall_vector_model", ""]),
                Case(["reset", "recall_vector_model"], config='{"recall_vector_model": "a/b"}'),
            ]
        )

    def test_wizard(self):
        stdins = [
            "",
            "6\n",
            " 6 \n",
            "5\nAggressive \n",
            "5\nturbo\n",
            "5\n",
            "1\n70000\n",
            "1\n\n",
            "2\n5\n",
            "+3\n 0.4 \n",
            "4\n",
            "0\n",
            "05\n",
            "x\n",
            "7\n",
            "1\r\n9_0000\r\n",
        ]
        self.cases([Case(["wizard"], stdin=stdin) for stdin in stdins])
        self.cases(
            [
                Case(["wizard"], stdin="4\n60\n", config=nested(993, "x")),
                Case(["wizard"], stdin="4\n60\n", config=nested(994, "x")),
                Case(["wizard"], stdin="5\nbalanced\n", config=nested(993, "x")),
                Case(["wizard"], stdin="5\nbalanced\n", config=nested(994, "x")),
                Case(["wizard"], stdin="6\n", config=nested(9999)),
                Case(["wizard"], stdin="1\n70000\n", env={"IDLE_COMPACT_TOKENS": "50000"}),
            ]
        )


HANDOVER_STUB = """#!/bin/sh
printf '%s\\n' "$@"
exit 9
"""


@skip_on_windows("the hand-over stub is a shell script, and Windows Python has no real execv")
class TestHandOver(unittest.TestCase):
    """The Python script runs the compiled twin from ~/.claude/scripts/bin when it is there."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="config-handover-"))
        self.home = self.root / "home"
        self.compiled = self.home / ".claude" / "scripts" / "bin" / BINARY
        self.compiled.parent.mkdir(parents=True)
        self.compiled.write_text(HANDOVER_STUB)
        self.compiled.chmod(0o755)
        self.script = self.copy_script()
        (self.root / "scripts" / "VERSION").write_text("v9.9.9\n")
        self.stamp("v9.9.9\n")

    def copy_script(self):
        hooks = self.root / "scripts" / "hooks"
        hooks.mkdir(parents=True)
        for module in HOOKS_DIR.glob("ctx_guard_*.py"):
            shutil.copy2(module, hooks)
        return Path(shutil.copy2(SCRIPT, hooks))

    def stamp(self, text):
        state = self.home / STATE_REL
        state.mkdir(parents=True, exist_ok=True)
        (state / "rust-binaries.release").write_text(text)

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def run_script(self, script=None, extra=None):
        script = script or self.script
        env = clean_env(self.home, None)
        env.pop("CTX_GUARD_COMPILED")
        env.update(extra or {})
        command = [sys.executable, str(script), "set", "idle_compact_wait", "45"]
        return subprocess.run(command, env=env, capture_output=True, text=True, timeout=30)

    def test_hands_over_with_the_same_arguments(self):
        result = self.run_script()
        self.assertEqual((result.returncode, result.stdout), (9, "set\nidle_compact_wait\n45\n"))

    def test_binaries_from_another_release_keep_python(self):
        for stamp in ("v9.9.8\n", ""):
            with self.subTest(stamp=stamp):
                self.stamp(stamp)
                self.assertEqual(self.run_script().returncode, 0)

    def test_a_script_without_a_version_keeps_python(self):
        (self.root / "scripts" / "VERSION").unlink()
        self.assertEqual(self.run_script().returncode, 0)

    def test_the_repo_script_without_a_version_keeps_python(self):
        self.assertEqual(self.run_script(script=SCRIPT).returncode, 0)

    def test_switched_off_keeps_python(self):
        result = self.run_script(extra={"CTX_GUARD_COMPILED": "off"})
        self.assertEqual(result.returncode, 0)
        self.assertIn("idle_compact_wait", result.stdout)

    def test_a_binary_that_cannot_run_keeps_python(self):
        self.compiled.chmod(0o644)
        self.assertEqual(self.run_script().returncode, 0)

    def test_a_binary_with_a_bad_format_keeps_python(self):
        self.compiled.write_bytes(b"\x00\x01not a program")
        self.assertEqual(self.run_script().returncode, 0)

    def test_the_script_does_not_hand_over_to_itself(self):
        self.compiled.unlink()
        self.compiled.symlink_to(self.script)
        result = self.run_script(script=self.compiled)
        self.assertEqual(result.returncode, 0)
        self.assertIn("idle_compact_wait", result.stdout)


def traceback_cut(text):
    """Text before a traceback, its last line, and what follows it, so frames are left out."""
    head, marker, tail = text.partition("Traceback (most recent call last):\n")
    if not marker:
        return text
    lines = tail.split("\n")
    error = next(i for i, line in enumerate(lines) if line and not line.startswith(" "))
    return head + marker + "\n".join(lines[error:])


@skip_without(BINARY)
class TestRecallVectorsInRust(unittest.TestCase):
    """Only Python can fetch the vector model; the Rust binary says so and exits 1."""

    def test_fetch_says_it_needs_the_python_version(self):
        root = Path(tempfile.mkdtemp(prefix="config-vectors-"))
        try:
            result = subprocess.run(
                [str(binary_path(BINARY)), "recall", "vectors", "fetch"],
                env=clean_env(root, None),
                capture_output=True,
                text=True,
                timeout=30,
            )
        finally:
            shutil.rmtree(root, ignore_errors=True)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertEqual(result.stderr.count("\n"), 1)
        self.assertIn("need the Python version", result.stderr)


@skip_without(BINARY)
class TestOutputOrder(unittest.TestCase):
    """With stderr joined to stdout, Python's held-back stdout lands after stderr lines."""

    def joined(self, kind, args, stdin):
        root = Path(tempfile.mkdtemp(prefix=f"config-order-{kind}-"))
        try:
            (root / STATE_REL).mkdir(parents=True)
            command = [sys.executable, str(SCRIPT)] if kind == "python" else [str(SCRIPT)]
            executable = None if kind == "python" else str(binary_path(BINARY))
            result = subprocess.run(
                [*command, *args],
                executable=executable,
                input=stdin,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                env=clean_env(root, None),
                timeout=30,
            )
            return result.returncode, traceback_cut(masked(result.stdout, root))
        finally:
            shutil.rmtree(root, ignore_errors=True)

    def test_order_matches(self):
        cases = (
            (["wizard"], b"9\n"),
            (["wizard"], b"1\nabc\n"),
            (["wizard"], b"5\nnope\n"),
            (["wizard"], b""),
            (["set", "idle_compact_wait", "5"], b""),
            (["set", "idle_compact_ceiling", "20000"], b""),
            (["reset"], b"no\n"),
            (["preset", "x"], b""),
            (["bogus"], b""),
        )
        for args, stdin in cases:
            with self.subTest(args=args, stdin=stdin):
                python = self.joined("python", args, stdin)
                rust = self.joined("rust", args, stdin)
                self.assertEqual(rust, python)


if __name__ == "__main__":
    unittest.main()
