"""The Rust context-base must print exactly what the Python script prints, for the same files.

Both sides read one temp HOME with fake transcripts. The exit code and the stdout bytes are
compared; stderr is not, since Python prints a traceback where the Rust twin prints one line.
File times sit hours away from the cutoff, so the two runs a few milliseconds apart pick the
same files. Servers in the deferred tools never tie on their count, since Python orders ties by
the string hash seed.
"""

import json
import os
import random
import shutil
import stat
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
    WINDOWS_RECURSION,
    binary_path,
    same_line_ends,
    skip_without,
    utf8_python_env,
    windows_env,
)

BINARY = "context-base"
SCRIPT = HOOKS_DIR / BINARY
HOUR = 3600
FUZZ_CASES = 150


def assistant(input_tokens=0, read=0, created=0, usage=None):
    usage = (
        usage
        if usage is not None
        else {
            "input_tokens": input_tokens,
            "cache_read_input_tokens": read,
            "cache_creation_input_tokens": created,
        }
    )
    return {"type": "assistant", "message": {"usage": usage}}


def compact(trigger="auto", metadata=None):
    metadata = metadata if metadata is not None else {"trigger": trigger}
    return {"type": "system", "subtype": "compact_boundary", "compactMetadata": metadata}


def attachment(kind, **fields):
    return {"type": "attachment", "attachment": {"type": kind, **fields}}


def summary(content):
    return {"type": "user", "isCompactSummary": True, "message": {"content": content}}


def skills(*pairs, key="skills"):
    return attachment("invoked_skills", **{key: [{"name": n, "content": c} for n, c in pairs]})


def delta(added=(), removed=(), readded=()):
    return attachment(
        "deferred_tools_delta",
        addedNames=list(added),
        removedNames=list(removed),
        readdedNames=list(readded),
    )


def encoded(rows):
    if isinstance(rows, bytes):
        return rows
    return "".join((r if isinstance(r, str) else json.dumps(r)) + "\n" for r in rows).encode()


def run(command, home, cwd):
    env = {
        "HOME": str(home),
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "CTX_GUARD_COMPILED": "off",
        **windows_env(home),
        **utf8_python_env(),
    }
    result = subprocess.run(command, capture_output=True, env=env, cwd=cwd, timeout=60)
    return result.returncode, same_line_ends(result.stdout)


class Layout:
    """A temp HOME with ~/.claude/projects that both sides read."""

    def __init__(self):
        self.root = Path(tempfile.mkdtemp(prefix="context-base-parity-"))
        self.home = self.root / "home"
        self.projects = self.home / ".claude" / "projects"
        self.projects.mkdir(parents=True)
        self.now = time.time()

    def transcript(self, relative, rows, hours_ago=1.0):
        path = self.projects / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(encoded(rows))
        stamp = self.now - hours_ago * HOUR
        os.utime(path, (stamp, stamp))
        return path

    def both(self, *args):
        python = run([sys.executable, str(SCRIPT), *args], self.home, self.root)
        rust = run([str(binary_path(BINARY)), *args], self.home, self.root)
        return python, rust


class ParityBase(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        self.fresh()

    def fresh(self):
        self.layout = Layout()
        self.addCleanup(shutil.rmtree, self.layout.root, ignore_errors=True)

    def assert_same(self, *args):
        python, rust = self.layout.both(*args)
        self.assertEqual(rust, python)
        return python

    def assert_both_modes(self, *args):
        text = self.assert_same(*args)
        json_out = self.assert_same(*args, "--json")
        return text, json_out

    def rows(self, rows, relative="p/s.jsonl", hours_ago=1.0):
        return self.layout.transcript(relative, rows, hours_ago)


def typical_session():
    return [
        {"type": "user", "message": {"content": "hi"}},
        assistant(10, 20000, 3000),
        assistant(5, 25000, 100),
        compact("auto"),
        summary("the summary text " * 40),
        attachment("plan_file_reference", content="plan " * 90),
        skills(("review", "x" * 900), ("deploy", "y" * 300)),
        attachment("todo", items=["a", "b"], uuid="ignored-key"),
        assistant(3, 18000, 2000),
        compact("manual"),
        attachment("nested_memory", content={"path": "a", "content": "m" * 500}),
        assistant(2, 15000, 1000),
        delta(["Read", "mcp__srv__a", "mcp__srv__b", "mcp__login__authenticate"], ["Read"]),
    ]


@skip_without(BINARY)
class TestReport(ParityBase):
    def test_typical_sessions(self):
        self.rows(typical_session(), "a/one.jsonl", 5)
        self.rows(typical_session()[:6] + [assistant(1, 1, 1)], "b/two.jsonl", 2)
        self.rows([assistant(7, 8, 9)], "c/three.jsonl", 3)
        text, _ = self.assert_both_modes()
        self.assertIn(b"Context base", text[1])

    def test_days_window_and_flags(self):
        self.rows(typical_session(), "a/old.jsonl", 24 * 10)
        self.rows(typical_session(), "a/new.jsonl", 1)
        for args in (
            ("--days", "14"),
            ("--days", "3"),
            ("--days", "0"),
            ("--json", "--days", "30"),
        ):
            self.assert_same(*args)

    def test_empty_projects(self):
        self.assert_both_modes()

    def test_projects_flag_variants(self):
        self.rows(typical_session(), "x/s.jsonl")
        projects = str(self.layout.projects)
        for value in (
            projects,
            projects + "/",
            projects + "//",
            "home/.claude/projects",
            "",
            str(self.layout.root),
            str(self.layout.root / "missing"),
            str(self.layout.projects / "x" / "s.jsonl"),
        ):
            with self.subTest(value=value):
                self.assert_same("--projects", value, "--days", "1")
                self.assert_same("--projects", value, "--json", "--days", "1")

    def test_projects_flag_without_value(self):
        self.rows(typical_session())
        self.assert_same("--projects")
        self.assert_same("--json", "--projects")


@skip_without(BINARY)
class TestDaysArgument(ParityBase):
    def setUp(self):
        super().setUp()
        self.rows(typical_session(), "p/a.jsonl", 30)
        self.rows([assistant(1, 2, 3)], "p/b.jsonl", 0.5)

    def test_days_values(self):
        for value in (
            "14",
            " 2 ",
            "\t1\n",
            "+0_7",
            "1_0",
            "1__0",
            "_1",
            "1_",
            "-1",
            "-0",
            "+",
            "",
            "abc",
            "1.5",
            "١٤",
            "１",
            " 1　",
            "\x1c1",
            "+ 1",
            "0" * 4300 + "1",
            "1" + "0" * 4299,
            "1" * 4301,
            "1" * 300,
            "9" * 400,
            "--json",
        ):
            with self.subTest(value=value[:20]):
                self.assert_same("--days", value)
                self.assert_same("--json", "--days", value)

    def test_days_missing_value_and_repeat(self):
        self.assert_same("--days")
        self.assert_same("--days", "1", "--days", "40")


@skip_without(BINARY)
class TestGlob(ParityBase):
    def test_hidden_subagents_and_nesting(self):
        self.rows([assistant(1)], ".hidden/a.jsonl", 1)
        self.rows([assistant(2)], "p/.b.jsonl", 2)
        self.rows([assistant(3)], "p/subagents/c.jsonl", 3)
        self.rows([assistant(4)], "p/deep/er/d.jsonl", 4)
        self.rows([assistant(5)], "p/e.JSONL", 5)
        self.rows([assistant(6)], "p/f.json", 6)
        self.rows([assistant(7)], "top.jsonl", 7)
        self.assert_both_modes()

    def test_symlinked_folder_and_folder_named_jsonl(self):
        target = self.layout.root / "elsewhere"
        target.mkdir()
        (target / "linked.jsonl").write_bytes(encoded([assistant(11)]))
        (self.layout.projects / "link").symlink_to(target)
        (self.layout.projects / "dir.jsonl").mkdir()
        self.rows([assistant(12)], "p/s.jsonl")
        self.assert_both_modes()

    def test_broken_symlink_crashes(self):
        self.rows([assistant(1)])
        (self.layout.projects / "gone.jsonl").symlink_to(self.layout.root / "nothing")
        python, _ = self.assert_both_modes()
        self.assertEqual(python[0], 1)

    def test_same_mtime_keeps_listing_order(self):
        for name in ("b", "a", "c", "z", "m"):
            self.rows([assistant(ord(name)), delta([f"mcp__{name}__t"])], f"p/{name}.jsonl", 2)
        self.assert_both_modes()

    def test_order_follows_mtime(self):
        for index, name in enumerate(("b", "a", "c")):
            self.rows([assistant(index + 1), delta([f"mcp__{name}__t"])], f"p/{name}.jsonl", index)
        self.assert_both_modes()

    def test_unreadable_file_is_empty(self):
        path = self.rows([assistant(3)], "p/locked.jsonl")
        self.rows([assistant(4)], "p/open.jsonl", 2)
        path.chmod(0)
        try:
            self.assert_both_modes()
        finally:
            path.chmod(stat.S_IRUSR | stat.S_IWUSR)


@skip_without(BINARY)
class TestCorruptLines(ParityBase):
    def test_junk_lines(self):
        self.rows(
            b"not json\n"
            b"\xef\xbb\xbf" + json.dumps(assistant(9)).encode() + b"\n"
            b"[1, 2]\n"
            b"42\n"
            b'"text"\n'
            b"\n"
            b"{bad\n"
            + json.dumps(assistant(1, 2)).encode()
            + b"\r"
            + json.dumps(compact()).encode()
            + b"\r\n"
            + json.dumps(attachment("todo", content="\xff")).encode()
            + b"\n"
            b'{"type": "assistant", "message": {"usage": {"input_tokens": 5\xff\xfe}}}\n'
            + json.dumps(assistant(3, 4)).encode()
        )
        self.assert_both_modes()

    def test_odd_line_breaks(self):
        line = json.dumps(assistant(4, 5)).encode()
        self.rows(
            line
            + b"\x00"
            + line
            + b"\n"
            + line.replace(b"5}", "5}\u2028".encode())
            + b"\n"
            + line.replace(b"5}", "5}\x85".encode())
            + b"\n"
            + line
            + b"\x85"
            + line
            + b"\n"
            + json.dumps(compact()).encode("utf-16")
            + b"\n"
            + json.dumps(assistant(7)).encode("utf-16-le")
            + b"\n"
            + b"\r\r\n\n"
            + json.dumps(summary("q" * 9)).encode()
            + b"\r"
            + json.dumps(assistant(2)).encode()
        )
        self.assert_both_modes()

    def test_large_transcript(self):
        rng = random.Random(56)
        rows = []
        for index in range(4000):
            rows.append(assistant(rng.randrange(1, 9999), rng.randrange(1, 99999)))
            rows.append(compact(rng.choice(["auto", "manual"])))
            rows.append(skills((f"s{index % 7}", "y" * rng.randrange(100, 3000))))
            rows.append(summary("z" * rng.randrange(100, 4000)))
        self.rows(rows)
        self.assert_both_modes()

    def test_constants_and_duplicate_keys(self):
        self.rows(
            [
                '{"type": "assistant", "message": {"usage": {"input_tokens": NaN}}}',
                '{"type": "assistant", "message": {"usage": {"input_tokens": Infinity}}}',
                '{"type": "assistant", "type": "user", "message": {"usage": {"input_tokens": 5}}}',
                '{"type": "user", "type": "assistant", "message": {"usage": {"input_tokens": 6}}}',
            ]
        )
        self.assert_both_modes()

    def test_long_int_line_is_skipped(self):
        self.rows(
            [
                '{"type": "assistant", "message": {"usage": {"input_tokens": 1'
                + "0" * 4300
                + "}}}",
                '{"type": "assistant", "message": {"usage": {"input_tokens": 1'
                + "0" * 4299
                + "}}}",
            ]
        )
        self.assert_both_modes()

    @unittest.skipIf(ON_WINDOWS, WINDOWS_RECURSION)
    def test_nesting_depth(self):
        for depth in (9997, 9998, 9999):
            with self.subTest(depth=depth):
                self.fresh()
                line = '{"a": ' + "[" * (depth - 1) + "]" * (depth - 1) + "}"
                self.rows([assistant(1), line])
                self.assert_both_modes()

    def test_surrogate_escapes(self):
        self.rows(
            [
                compact(),
                attachment("\ud800kind", content="x" * 40),
                skills(("\udcffskill", "y" * 80)),
                attachment("pair😀", content="z" * 10),
                assistant(1, 2, 3),
                delta(["mcp__\udc80srv__a", "mcp__\udc80srv__b", "mcp__ok__a"]),
            ]
        )
        text, json_out = self.assert_both_modes()
        self.assertEqual(text[0], 1)
        self.assertEqual(json_out[0], 0)


@skip_without(BINARY)
class TestCrashes(ParityBase):
    def check(self, rows):
        self.rows(rows)
        return self.assert_both_modes()

    def test_crash_paths(self):
        cases = {
            "message list": [{"type": "assistant", "message": [1]}],
            "usage list": [{"type": "assistant", "message": {"usage": [1]}}],
            "usage text": [assistant(usage={"input_tokens": "5"})],
            "usage dict value": [assistant(usage={"input_tokens": {"a": 1}})],
            "metadata list": [compact(metadata=[1])],
            "kind list": [compact(), attachment(["x"]), assistant(1)],
            "kind list without compact": [attachment(["x"]), assistant(1)],
            "skill name list": [compact(), skills((["n"], "c")), assistant(1)],
            "trigger list with tokens": [compact(["a"]), assistant(1)],
            "trigger list without tokens": [compact(["a"])],
            "mixed triggers": [compact("auto"), assistant(1), compact(5), assistant(2)],
            "skills number": [compact(), attachment("invoked_skills", skills=5), assistant(1)],
            "content number": [compact(), attachment("invoked_skills", content=5), assistant(1)],
            "added number": [attachment("deferred_tools_delta", addedNames=5)],
            "removed number": [attachment("deferred_tools_delta", removedNames=5)],
            "readded number": [attachment("deferred_tools_delta", readdedNames=True)],
            "deferred name number": [delta([5])],
            "deferred name list": [delta([["a"]])],
            "median nan": [assistant(usage={"input_tokens": float("nan")})],
            "median inf": [assistant(usage={"input_tokens": float("inf")})],
            "summary content number": [compact(), summary(7), assistant(1)],
        }
        for name, rows in cases.items():
            with self.subTest(name=name):
                self.fresh()
                self.check(rows)

    def test_text_size_depth(self):
        for depth in (495, 496, 497, 498):
            with self.subTest(depth=depth):
                self.fresh()
                nested = "x"
                for _ in range(depth):
                    nested = [nested]
                self.check([compact(), attachment("todo", content=nested), assistant(1)])

    def test_huge_sum_output(self):
        nines = "9" * 4300
        usage = f'{{"input_tokens": {nines}, "cache_read_input_tokens": {nines}}}'
        self.check([f'{{"type": "assistant", "message": {{"usage": {usage}}}}}'])

    def test_huge_tokens_print(self):
        self.check([compact(), summary("x" * 10), assistant(usage={"input_tokens": 10**400})])

    def test_float_overflow_median(self):
        self.rows([assistant(usage={"input_tokens": 10**400})], "p/a.jsonl", 2)
        self.check([assistant(usage={"input_tokens": 10**400})])


@skip_without(BINARY)
class TestNumbers(ParityBase):
    def test_number_shapes(self):
        self.rows(
            [assistant(usage={"input_tokens": 1.5, "cache_read_input_tokens": 2})], "p/a.jsonl", 6
        )
        self.rows([assistant(usage={"input_tokens": True})], "p/b.jsonl", 5)
        self.rows([assistant(usage={"input_tokens": -40})], "p/c.jsonl", 4)
        self.rows([assistant(usage={"input_tokens": 10**30})], "p/d.jsonl", 3)
        self.rows(
            [assistant(usage={"input_tokens": 1e300, "cache_read_input_tokens": 1e300})],
            "p/e.jsonl",
            2,
        )
        self.rows([assistant(usage={"input_tokens": 12345678.25})], "p/f.jsonl", 1)
        self.assert_both_modes()

    def test_even_and_odd_medians(self):
        for count in (1, 2, 3, 4, 7):
            with self.subTest(count=count):
                self.fresh()
                for index in range(count):
                    self.rows(
                        [assistant(1000 * (index * 7 % 5) + 3)], f"p/{index}.jsonl", index + 1
                    )
                self.assert_both_modes()

    def test_float_median_and_negative_zero(self):
        self.rows([assistant(usage={"input_tokens": 2.5})], "p/a.jsonl", 3)
        self.rows(
            [assistant(usage={"input_tokens": -0.0, "cache_read_input_tokens": 3.25})],
            "p/b.jsonl",
            2,
        )
        self.rows([assistant(usage={"input_tokens": 1e16})], "p/c.jsonl", 1)
        self.rows([assistant(usage={"input_tokens": 1e22})], "p/d.jsonl", 0.5)
        self.assert_both_modes()

    def test_compact_tokens_of_many_kinds(self):
        self.rows(
            [
                compact("auto"),
                summary("a" * 10),
                assistant(usage={"input_tokens": 2.75}),
                compact("auto"),
                summary("b" * 30),
                assistant(usage={"input_tokens": 10**20}),
                compact("manual"),
                summary("c" * 3),
                assistant(usage={"input_tokens": True}),
                compact("manual"),
                summary("d" * 5),
                assistant(9),
            ]
        )
        self.assert_both_modes()


@skip_without(BINARY)
class TestTriggersAndKinds(ParityBase):
    def test_trigger_shapes(self):
        cases = {
            "numbers": [
                compact(2),
                assistant(1),
                compact(1.0),
                assistant(2),
                compact(True),
                assistant(3),
            ],
            "nan": [compact(float("nan")), assistant(1)],
            "falsy": [
                compact(""),
                assistant(1),
                compact(0),
                assistant(2),
                compact(None),
                assistant(3),
            ],
            "no metadata": [
                compact(metadata={}),
                assistant(1),
                compact(metadata=None),
                assistant(5),
            ],
            "long": [compact("a" * 40), assistant(1), compact("b"), assistant(2)],
            "no tokens": [compact("auto"), summary("x"), compact("manual"), assistant(4)],
        }
        for name, rows in cases.items():
            with self.subTest(name=name):
                self.fresh()
                self.rows(rows)
                self.assert_both_modes()

    def test_kind_shapes(self):
        self.rows(
            [
                compact(),
                attachment(3, content="a" * 10),
                attachment(3.0, content="b" * 10),
                attachment(True, content="c" * 10),
                attachment(1.5, content="d" * 10),
                attachment(float("nan"), content="e" * 10),
                attachment("", content="f" * 10),
                attachment("x" * 40, content="g" * 10),
                {
                    "type": "user",
                    "attachment": "not a dict",
                    "isCompactSummary": True,
                    "message": {"content": [{"type": "text", "text": "s" * 50}]},
                },
                {"type": "user", "attachment": {"content": "no type"}},
                assistant(5),
            ]
        )
        self.assert_both_modes()

    def test_skill_shapes(self):
        self.rows(
            [
                compact(),
                skills(("a", "1" * 50), ("b", "2" * 70)),
                skills(("a", "3" * 20), key="content"),
                attachment(
                    "invoked_skills", skills=[{"skillName": "c", "body": "4" * 30}, "plain", 5]
                ),
                attachment("invoked_skills", skills=[], content=[{"name": "", "x": "5" * 9}]),
                attachment("invoked_skills", skills="ab"),
                attachment("invoked_skills", skills={"k": 1}),
                attachment(
                    "invoked_skills", skills=[{"name": 7, "t": "6" * 11}, {"name": 7.0, "t": "7"}]
                ),
                assistant(1),
            ]
        )
        self.assert_both_modes()

    def test_many_skills_and_kinds(self):
        rows = [compact()]
        for index in range(14):
            rows.append(attachment(f"kind{index}", content="k" * (index * 37 % 101 + 1)))
            rows.append(skills((f"skill{index}", "s" * (index * 53 % 97 + 1))))
        rows.append(assistant(1))
        self.rows(rows)
        self.assert_both_modes()


@skip_without(BINARY)
class TestDeferred(ParityBase):
    def test_delta_shapes(self):
        self.rows(
            [
                delta(["mcp__a__x", "mcp__a__y", "mcp__a__z", "mcp__b__authenticate"]),
                attachment(
                    "deferred_tools_delta", addedNames="mcp__c__q", removedNames={"mcp__a__z": 1}
                ),
                delta(readded=["mcp__d__complete_authentication", "mcp__d__authenticate"]),
                delta(
                    [
                        "mcp__a__w",
                        "Bash",
                        "mcp__",
                        "mcp__e",
                        "mcp____x",
                        "mcp____y",
                        "mcp____z",
                        "mcp____v",
                    ],
                    removed=[1, 1.0, True],
                ),
                attachment(
                    "deferred_tools_delta", addedNames=None, removedNames=0, readdedNames=""
                ),
            ]
        )
        self.assert_both_modes()

    def test_falls_back_to_older_file(self):
        self.rows([delta(["mcp__old__a", "mcp__old__b", "mcp__x__authenticate"])], "p/old.jsonl", 3)
        self.rows([delta(["mcp__gone__a"], ["mcp__gone__a"])], "p/new.jsonl", 1)
        self.assert_both_modes()

    def test_many_servers(self):
        names = [f"mcp__s{index}__t{tool}" for index in range(13) for tool in range(index + 3)]
        self.rows([delta(names + ["Read", "Grep", "mcp__lone__authenticate"])])
        self.assert_both_modes()


def stub_binary(home, body):
    path = home / ".claude" / "scripts" / "bin" / BINARY
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\n" + body + "\n", encoding="utf-8", newline="\n")
    path.chmod(0o755)
    return path


def run_script(home, *args, compiled=None):
    env = {"HOME": str(home), "PATH": os.environ.get("PATH", "/usr/bin:/bin")}
    if compiled is not None:
        env["CTX_GUARD_COMPILED"] = compiled
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args], capture_output=True, env=env, timeout=60
    )


@unittest.skipIf(sys.platform == "win32", "stub binaries are shell scripts")
class TestHandover(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp(prefix="context-base-handover-"))
        (self.home / ".claude" / "projects").mkdir(parents=True)

    def test_hands_args_and_status_to_binary(self):
        stub_binary(self.home, 'echo "compiled $*"; exit 3')
        result = run_script(self.home, "--days", "2", "--json")
        self.assertEqual((result.returncode, result.stdout), (3, b"compiled --days 2 --json\n"))

    def test_cannot_start_falls_back(self):
        for status in (126, 127):
            with self.subTest(status=status):
                stub_binary(self.home, f"exit {status}")
                result = run_script(self.home, "--json")
                self.assertEqual(result.returncode, 0)
                self.assertEqual(json.loads(result.stdout)["sessions"], 0)

    def test_off_switch_skips_binary(self):
        stub_binary(self.home, "echo compiled; exit 0")
        result = run_script(self.home, "--json", compiled="off")
        self.assertEqual(json.loads(result.stdout)["days"], 7)

    def test_non_executable_binary_is_ignored(self):
        stub_binary(self.home, "echo compiled").chmod(0o644)
        result = run_script(self.home, "--json")
        self.assertEqual(json.loads(result.stdout)["days"], 7)

    def test_signal_maps_to_shell_status(self):
        stub_binary(self.home, "kill -TERM $$")
        result = run_script(self.home)
        self.assertEqual(result.returncode, 128 + 15)


def random_value(rng, depth=0):
    choice = rng.randrange(9 if depth < 2 else 6)
    if choice == 0:
        return rng.choice([None, True, False, 0, 1, -3, 2.5, float("nan")])
    if choice in (1, 2):
        return rng.choice(["", "a", "abc" * rng.randrange(1, 20), "été", "\U0001f600"])
    if choice in (3, 4, 5):
        return rng.randrange(-5, 200000)
    if choice in (6, 7):
        return [random_value(rng, depth + 1) for _ in range(rng.randrange(4))]
    keys = ["type", "content", "uuid", "text", "name", "x"]
    return {rng.choice(keys): random_value(rng, depth + 1) for _ in range(rng.randrange(4))}


def random_tokens(rng):
    return (
        rng.choice(
            [
                0,
                1,
                rng.randrange(1, 300000),
                rng.randrange(1, 300000),
                2.5,
                True,
                None,
                rng.randrange(1, 10**12),
            ]
        )
        if rng.random() > 0.01
        else float("nan")
    )


def random_entry(rng, server):
    choice = rng.randrange(10)
    if choice < 3:
        return assistant(
            usage={
                "input_tokens": random_tokens(rng),
                "cache_read_input_tokens": rng.randrange(0, 90000),
            }
        )
    if choice == 3:
        return compact(rng.choice(["auto", "manual", "auto", "", "other"]))
    if choice == 4:
        return summary(random_value(rng))
    if choice == 5:
        return skills(
            *[(rng.choice("abcdefg"), random_value(rng)) for _ in range(rng.randrange(3))]
        )
    if choice == 6:
        names = [
            f"mcp__{server}__{rng.choice(['a', 'b', 'c', 'authenticate'])}"
            for _ in range(rng.randrange(5))
        ]
        return delta(names, rng.sample(names, rng.randrange(len(names) + 1)))
    if choice == 7:
        return attachment(
            rng.choice(["todo", "plan", "memory", "hook", "file"]), body=random_value(rng)
        )
    return {
        "type": rng.choice(["user", "system", "progress"]),
        "message": {"content": random_value(rng)},
    }


@skip_without(BINARY)
class TestFuzz(ParityBase):
    def test_random_transcripts(self):
        rng = random.Random(20261215)
        for case in range(FUZZ_CASES):
            with self.subTest(case=case):
                self.fresh()
                server = rng.choice(["s0", "s1", "s2"])
                for index in range(rng.randrange(1, 4)):
                    rows = [random_entry(rng, server) for _ in range(rng.randrange(1, 25))]
                    self.rows(rows, f"p{index % 2}/{index}.jsonl", rng.uniform(0.2, 50))
                self.assert_same("--json", "--days", "1")
                self.assert_same("--days", str(rng.randrange(0, 5)))

    def test_nan_token_lists_sort_like_python(self):
        rng = random.Random(7)
        for case in range(20):
            with self.subTest(case=case):
                self.fresh()
                for index in range(rng.randrange(3, 12)):
                    tokens = rng.choice([float("nan"), rng.randrange(1, 1000), rng.random() * 999])
                    self.rows(
                        [assistant(usage={"input_tokens": tokens})], f"p/{index}.jsonl", index + 1
                    )
                self.assert_same("--json")


if __name__ == "__main__":
    unittest.main()
