"""Runs hooks/ctx_guard_settings.py and the ctx-guard-settings binary on the same files.

Both sides run one after the other in the same temp folder, rebuilt from scratch before each run,
so every path is equal and settings.json can be compared byte for byte. Only the stamps of the
backups a run makes and the random temp file names are masked.
"""

import json
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from rust_parity import (
    HOOKS_DIR,
    ON_TARGET_PYTHON,
    ON_WINDOWS,
    WINDOWS_ERROR_TEXT,
    WINDOWS_RECURSION,
    base_env,
    binary_path,
    same_line_ends,
    skip_on_windows,
    skip_without,
)

BINARY = "ctx-guard-settings"
SCRIPT = HOOKS_DIR / "ctx_guard_settings.py"
BACKUP_STAMP = re.compile(r"\.bak\.(\d+)$")
TEMP_NAME = re.compile(r"\.settings\.[^/\s']*\.tmp")
FUZZ_CASES = 200
FUZZ_SEED = 20261215
OUR_SCRIPTS = (
    "context-guard",
    "ctxwarn",
    "idle-compact",
    "bash-budget",
    "output-budget",
    "ctx-status",
    "session-snapshot",
)
EVENTS = ("PreToolUse", "PostToolUse", "SessionStart", "UserPromptSubmit", "Notification", "Stop")
MERGE = ("{S}", "{H}", "{P}")
REMOVE = ("--remove", "{S}", "{H}")
REMOVE_BARE = ("--remove", "{S}")
COMPILED_ONLY = '[ "${{CTX_GUARD_COMPILED:-}}" != off ] && [ -x {binary} ] && exec {call}; exit 0'


def home_of(work):
    return work / "home"


def settings_of(work):
    return home_of(work) / ".claude" / "settings.json"


def hooks_of(work):
    return home_of(work) / ".claude" / "scripts" / "hooks"


def write_bytes(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def settings_text(text):
    """Setup that writes settings.json with the given text, or bytes as they are."""

    def setup(work):
        data = text if isinstance(text, bytes) else text.encode("utf-8", "surrogatepass")
        write_bytes(settings_of(work), data)

    return setup


def no_settings(work):
    home_of(work).mkdir(parents=True)


def with_backups(setup, stamps):
    """Adds old settings.json.bak.<stamp> files next to settings.json."""

    def wrapped(work):
        setup(work)
        for stamp in stamps:
            write_bytes(
                settings_of(work).with_name(f"settings.json.bak.{stamp}"), f"{stamp}".encode()
            )

    return wrapped


def symlinked(text, dangling=False):
    """settings.json is a link to real/settings.json one folder up."""

    def setup(work):
        target = work / "real" / "settings.json"
        target.parent.mkdir(parents=True)
        if not dangling:
            target.write_text(text, encoding="utf-8")
        link = settings_of(work)
        link.parent.mkdir(parents=True)
        link.symlink_to(Path("..") / ".." / "real" / "settings.json")

    return setup


def with_mode(setup, mode):
    def wrapped(work):
        setup(work)
        os.chmod(settings_of(work), mode)

    return wrapped


def merged_with(python):
    """Setup that leaves the settings.json a first Python run with this python argument writes."""

    def setup(work):
        home_of(work).mkdir(parents=True)
        argv = substitute(MERGE, work, None, python)
        env = base_env(home_of(work))
        subprocess.run([sys.executable, str(SCRIPT), *argv], env=env, check=True)

    return setup


already_merged = merged_with("/usr/bin/python3")
compiled_only_merged = merged_with("")


def users_own_snapshot(work):
    """The user's own session-snapshot in our hooks dir, wired as a Stop hook."""
    stop = [{"hooks": [{"type": "command", "command": str(hooks_of(work) / "session-snapshot")}]}]
    write_bytes(settings_of(work), json.dumps({"hooks": {"Stop": stop}}).encode())


def settings_dir(work):
    settings_of(work).mkdir(parents=True)


def substitute(argv, work, hooks_dir, python):
    values = {"{S}": str(settings_of(work)), "{H}": hooks_dir or str(hooks_of(work)), "{P}": python}
    return [values.get(arg, arg) for arg in argv]


def mask_name(relative, preset):
    match = BACKUP_STAMP.search(relative)
    if match and match.group(1) not in preset:
        relative = relative[: match.start()] + ".bak.<new>"
    return TEMP_NAME.sub(".settings.<tmp>.tmp", relative)


def entry_of(full, relative):
    if full.is_symlink():
        return (relative, "link", os.readlink(full))
    mode = full.stat().st_mode & 0o777
    if full.is_dir():
        return (relative, "dir", mode)
    return (relative, "file", same_line_ends(full.read_bytes()), mode)


def snapshot(work, preset):
    rows = []
    for directory, names, files in os.walk(work):
        for name in names + files:
            full = Path(directory) / name
            relative = mask_name(full.relative_to(work).as_posix(), preset)
            rows.append(entry_of(full, relative))
    return sorted(rows, key=repr)


def preset_stamps(work):
    return {match.group(1) for path in work.rglob("*") if (match := BACKUP_STAMP.search(path.name))}


def comparable_stderr(text, code):
    text = TEMP_NAME.sub(".settings.<tmp>.tmp", text)
    if code == 1:
        lines = text.strip().splitlines()
        last = lines[-1] if lines else ""
        # Python 3.14 appends a chain of "when serializing ..." lines after a
        # RecursionError from json.dump; the error itself is the same one.
        if last.startswith("when serializing"):
            return "RecursionError: maximum recursion depth exceeded"
        return last
    return text


def make_writable_and_retry(function, path, _error):
    """Windows refuses to delete a read-only file, which a failed write can leave behind."""
    os.chmod(path, 0o700)
    function(path)


def run_side(command, work, setup, argv, hooks_dir, python, keep=None):
    if work.exists():
        shutil.rmtree(work, onexc=make_writable_and_retry)
    work.mkdir()
    setup(work)
    preset = preset_stamps(work)
    env = base_env(home_of(work))
    if keep is not None:
        env["CTX_GUARD_KEEP_HOOKS"] = keep
    result = subprocess.run(
        command + substitute(argv, work, hooks_dir, python),
        env=env,
        cwd=work,
        capture_output=True,
        timeout=120,
    )
    stderr = same_line_ends(result.stderr).decode("utf-8", "backslashreplace")
    return {
        "code": result.returncode,
        "stderr": comparable_stderr(stderr, result.returncode),
        "stdout": same_line_ends(result.stdout),
        "files": snapshot(work, preset),
    }


SURROGATE_POSITION = re.compile(r"position \d+: surrogates not allowed")


def without_surrogate_position(side):
    stderr = SURROGATE_POSITION.sub("position N: surrogates not allowed", side["stderr"])
    return {**side, "stderr": stderr}


def differs_only_by_surrogate_position(python_side, rust_side):
    """Windows Python counts the position after its text mode turns each newline into two characters."""
    if not ON_WINDOWS or python_side == rust_side:
        return False
    if not SURROGATE_POSITION.search(python_side["stderr"]):
        return False
    return without_surrogate_position(python_side) == without_surrogate_position(rust_side)


def run_both(setup, argv=MERGE, hooks_dir=None, python="/usr/bin/python3", keep=None):
    with tempfile.TemporaryDirectory() as scratch:
        work = Path(os.path.realpath(scratch)) / "w"
        python_side = run_side(
            [sys.executable, str(SCRIPT)], work, setup, argv, hooks_dir, python, keep
        )
        rust_side = run_side([str(binary_path(BINARY))], work, setup, argv, hooks_dir, python, keep)
    return python_side, rust_side


def target_only(*texts):
    """Inputs whose error wording changed in a 3.13 patch release; the port follows TARGET_PYTHON."""
    return texts if ON_TARGET_PYTHON else ()


def nested(depth, inner="1"):
    return "[" * depth + inner + "]" * depth


@skip_without(BINARY)
class SettingsParityTest(unittest.TestCase):
    def assert_same(self, setup, argv=MERGE, **options):
        python_side, rust_side = run_both(setup, argv, **options)
        if differs_only_by_surrogate_position(python_side, rust_side):
            self.skipTest(f"surrogate error position: {WINDOWS_ERROR_TEXT}")
        self.assertEqual(rust_side, python_side)
        return python_side

    def assert_both_modes(self, setup, **options):
        for argv in (MERGE, REMOVE, REMOVE_BARE):
            with self.subTest(argv=argv):
                self.assert_same(setup, argv, **options)

    def test_missing_settings_file(self):
        self.assert_both_modes(no_settings)

    def test_missing_claude_folder_is_created(self):
        self.assert_same(lambda work: work.mkdir(exist_ok=True))

    def test_empty_object(self):
        self.assert_both_modes(settings_text("{}"))

    def test_a_blank_file_or_a_byte_order_mark_does_not_stop_the_install(self):
        for text in ("", " \n", "\ufeff{}", '\ufeff{"model": "opus"}'):
            with self.subTest(text=text):
                self.assertEqual(self.assert_same(settings_text(text))["code"], 0)

    def test_foreign_hooks_kept(self):
        foreign = {
            "model": "opus",
            "hooks": {
                "PreToolUse": [
                    {"matcher": "Bash", "hooks": [{"type": "command", "command": "other.sh"}]}
                ],
                "Stop": [{"hooks": [{"type": "command", "command": "python3 /x/context-guard"}]}],
            },
        }
        self.assert_both_modes(settings_text(json.dumps(foreign)))

    def test_old_entries_replaced_and_rerun_is_noop(self):
        def installed(work):
            hooks = hooks_of(work)
            old = {
                "hooks": {
                    "PreToolUse": [
                        {
                            "matcher": "Bash",
                            "hooks": [
                                {"type": "command", "command": f"python3 {hooks}/context-guard"}
                            ],
                        },
                        {"matcher": "Bash", "hooks": [{"type": "command", "command": "keep-me"}]},
                    ],
                    "UserPromptSubmit": [
                        {"hooks": [{"type": "command", "command": f"python3 -S {hooks}/ctxwarn"}]}
                    ],
                    "Notification": [
                        {
                            "hooks": [
                                {
                                    "type": "command",
                                    "command": "/usr/bin/python3 ~/.claude/scripts/hooks/idle-compact",
                                }
                            ]
                        }
                    ],
                }
            }
            write_bytes(settings_of(work), json.dumps(old, indent=4).encode())

        self.assert_both_modes(installed)
        self.assert_both_modes(with_backups(installed, ["1", "2", "3", "4", "5", "6", "7"]))

    def test_rerun_on_current_output_changes_nothing(self):
        side = self.assert_same(already_merged)
        self.assertFalse(any("bak" in row[0] for row in side["files"]))

    def test_an_empty_python_writes_compiled_only_commands(self):
        self.assert_same(no_settings, python="")
        self.assert_same(settings_text('{"env": {"CONTEXT_GUARD_BASH_WRAP": "off"}}'), python="")

    def test_compiled_only_rerun_changes_nothing(self):
        side = self.assert_same(compiled_only_merged, python="")
        self.assertFalse(any("bak" in row[0] for row in side["files"]))

    def test_switching_between_the_two_command_forms(self):
        self.assert_same(compiled_only_merged, python="/usr/bin/python3")
        self.assert_same(already_merged, python="")

    def test_a_move_to_compiled_only_swaps_our_stop_entry_for_the_binary(self):
        side = self.assert_same(already_merged, python="")
        settings = next(row for row in side["files"] if row[0] == "home/.claude/settings.json")
        self.assertIn(b"scripts/bin/session-snapshot", settings[2])

    def test_kept_hooks_are_neither_wired_nor_removed(self):
        for argv in (MERGE, REMOVE, REMOVE_BARE):
            for python in ("/usr/bin/python3", ""):
                with self.subTest(argv=argv, python=python):
                    side = self.assert_same(
                        users_own_snapshot, argv, python=python, keep="session-snapshot"
                    )
                    settings = next(
                        row for row in side["files"] if row[0] == "home/.claude/settings.json"
                    )
                    self.assertIn(b"session-snapshot", settings[2])
        self.assert_same(already_merged, keep="ctxwarn session-snapshot")
        self.assert_same(already_merged, REMOVE, keep="ctxwarn")

    def test_compiled_only_entries_are_removed(self):
        for argv in (REMOVE, REMOVE_BARE):
            with self.subTest(argv=argv):
                self.assert_same(compiled_only_merged, argv)

    def test_bash_wrap_off_variants(self):
        for value in ('"off"', '" OFF\\t"', '"on"', "false", "0", '"offf"', "null", '["off"]'):
            with self.subTest(value=value):
                self.assert_same(
                    settings_text(f'{{"env": {{"CONTEXT_GUARD_BASH_WRAP": {value}}}}}')
                )

    def test_non_list_and_non_dict_shapes(self):
        texts = (
            '{"hooks": []}',
            '{"hooks": null}',
            '{"hooks": {"PreToolUse": {}}}',
            '{"hooks": {"PreToolUse": [1, "x", null, {"hooks": 3}, {"hooks": [7, {"command": 5}]}]}}',
            '{"hooks": {"Stop": "nope", "PostToolUse": [{"matcher": 1}]}}',
            '{"env": [], "hooks": {}}',
        )
        for text in texts:
            with self.subTest(text=text):
                self.assert_both_modes(settings_text(text))

    @skip_on_windows("making a symlink on Windows needs extra rights")
    def test_symlinked_settings(self):
        self.assert_both_modes(symlinked('{"a": 1}'))
        self.assert_same(symlinked("", dangling=True))

    def test_file_mode_is_kept(self):
        for mode in (0o600, 0o444, 0o400):
            with self.subTest(mode=oct(mode)):
                if ON_WINDOWS and not mode & 0o200:
                    self.skipTest(f"cleanup of a read-only temp file: {WINDOWS_ERROR_TEXT}")
                self.assert_both_modes(with_mode(settings_text('{"a": 1}'), mode))

    def test_unparseable(self):
        texts = ("", "{", "{]", "nul", '{"a": 1,}', "\ufeff{}", "{} x", '{"a": "\\x"}', "[1, 2")
        for text in texts + target_only('"\\ud800'):
            with self.subTest(text=text):
                self.assert_both_modes(settings_text(text))

    def test_not_an_object(self):
        for text in ("[]", "[1, 2]", "1", '"x"', "null", "true", "1.5"):
            with self.subTest(text=text):
                self.assert_both_modes(settings_text(text))

    def test_bad_bytes(self):
        for data in (
            b'{"a": "\xff"}',
            b'{"a": "\xc3"}',
            b'{"a": "\xe2\x82"}',
            b"\xef\xbb\xbf{}",
            b'{"\xed\xa0\x80": 1}',
        ):
            with self.subTest(data=data):
                self.assert_both_modes(settings_text(data))

    def test_newlines_and_whitespace(self):
        for text in (
            '{\r\n"a": 1\r\n}',
            '{"a":\r1}',
            '{"a": "x\\r\\n"}',
            "\t\n {} \n\t",
            '{"a\r": 1}',
        ):
            with self.subTest(text=text):
                self.assert_both_modes(settings_text(text))

    def test_settings_is_a_directory(self):
        self.assert_both_modes(settings_dir)

    def test_unicode_and_escapes(self):
        texts = (
            '{"k": "caf\\u00e9 \u65e5\u672c \U0001f600", "e": "\\"\\\\\\/\\b\\f\\n\\r\\t\\u0000\\u001f\\u007f"}',
            '{"\u2028": "\u2029", "z": "\\u00ad\\ufeff"}',
            '{"a": "\\ud83d\\ude00", "b": "\\uDBFF\\uDFFF"}',
        )
        for text in texts:
            with self.subTest(text=text):
                self.assert_both_modes(settings_text(text))

    def test_lone_surrogates(self):
        texts = (
            '{"a": "\\ud800"}',
            '{"a": "\\udc00x", "b": 1}',
            '{"a": "\\ud800\\udc00\\udbff\\ud800x"}',
            '{"\\ud800": 1}',
            '{"a": ["ok", {"b": "\\udfff"}]}',
            '{"\\udbff": "\\udbff", "hooks": {}}',
        )
        for text in texts:
            with self.subTest(text=text):
                self.assert_both_modes(settings_text(text))

    def test_numbers(self):
        texts = (
            '{"a": 123456789012345678901234567890, "b": -0, "c": 1e400, "d": -1e400}',
            '{"a": -0.0, "b": 1.0, "c": 1E5, "d": 1.5e-7, "e": 0.1, "f": 5e-324, "g": 1.7976931348623157e308}',
            '{"a": NaN, "b": Infinity, "c": -Infinity}',
            '{"a": 1.0000000000000002, "b": 100000000000000000000.0, "c": 1e16, "d": 1e22}',
            '{"a": ' + "9" * 4300 + "}",
            '{"a": -' + "9" * 4300 + "}",
            '{"a": ' + "9" * 4301 + "}",
            '{"a": 1' + "0" * 5000 + ".5}",
        )
        for text in texts:
            with self.subTest(text=text[:60]):
                self.assert_both_modes(settings_text(text))

    def test_duplicate_keys(self):
        for text in (
            '{"a": 1, "a": 2}',
            '{"hooks": {}, "hooks": {"Stop": []}, "b": 1}',
            '{"a": {"x": 1, "x": [2]}}',
        ):
            with self.subTest(text=text):
                self.assert_both_modes(settings_text(text))

    def test_deep_nesting_near_copy_limit(self):
        for depth in (493, 494, 495, 496, 497, 498):
            with self.subTest(depth=depth):
                self.assert_same(settings_text('{"x": ' + nested(depth) + "}"))
                self.assert_same(settings_text('{"x": ' + nested(depth, '{"y": 1}') + "}"))

    def test_deep_nesting_near_dump_limit(self):
        for depth in (990, 991, 992, 993):
            with self.subTest(depth=depth):
                self.assert_same(settings_text('{"x": ' + nested(depth) + "}"), REMOVE)
                self.assert_same(settings_text('{"x": ' + nested(depth, '"\\ud800"') + "}"), REMOVE)

    @unittest.skipIf(ON_WINDOWS, WINDOWS_RECURSION)
    @unittest.skipUnless(ON_TARGET_PYTHON, "parse limit is 9998 only on the target Python")
    def test_deep_nesting_near_parse_limit(self):
        for depth in (9997, 9998, 9999, 10500):
            with self.subTest(depth=depth):
                self.assert_same(settings_text('{"x": ' + nested(depth) + "}"), REMOVE)

    def test_paths_with_spaces_and_quotes(self):
        for hooks_dir, python in (
            ("/opt/my hooks/dir", "/usr/bin/python3"),
            ("/tmp/it's here", "/Applications/My Python/bin/python3"),
            ('/tmp/"quoted"/$HOME/`x`', "python3 -E"),
            ("/tmp/caf\u00e9/hooks/", "/usr/bin/env python3"),
        ):
            with self.subTest(hooks_dir=hooks_dir, python=python):
                self.assert_same(no_settings, hooks_dir=hooks_dir, python=python)
                self.assert_same(settings_text('{"a": 1}'), hooks_dir=hooks_dir, python=python)

    def test_remove_with_other_hooks_dir(self):
        def installed_elsewhere(work):
            command = "python3 '/opt/my hooks/ctxwarn'"
            data = {
                "hooks": {
                    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": command}]}]
                }
            }
            write_bytes(settings_of(work), json.dumps(data).encode())

        for hooks_dir in ("/opt/my hooks", "/opt/my hooks/", "/elsewhere"):
            with self.subTest(hooks_dir=hooks_dir):
                self.assert_same(installed_elsewhere, REMOVE, hooks_dir=hooks_dir)
        self.assert_same(installed_elsewhere, REMOVE_BARE)

    def test_backup_pruning(self):
        stamps = ["1", "02", "3", "10", "9", "100", "8", "\u0661\u0662"]
        self.assert_both_modes(with_backups(settings_text('{"a": 1}'), stamps))
        self.assert_both_modes(with_backups(settings_text('{"a": 1}'), ["1", "2"]))

    def test_argument_errors(self):
        for argv in (("{S}",), ("{S}", "{H}"), ("--remove",), ("{S}", "{H}", "{P}", "extra")):
            with self.subTest(argv=argv):
                self.assert_same(settings_text("{}"), argv)

    def test_no_arguments_does_nothing(self):
        with tempfile.TemporaryDirectory() as scratch:
            work = Path(os.path.realpath(scratch)) / "w"
            side = run_side([str(binary_path(BINARY))], work, settings_text("{}"), (), None, "")
        self.assertEqual(side["code"], 0)
        self.assertEqual(side["stderr"], "")
        self.assertEqual(
            [row[0] for row in side["files"]],
            ["home", "home/.claude", "home/.claude/settings.json"],
        )

    @skip_on_windows("a Windows path is always Unicode, so it cannot hold bytes that are not UTF-8")
    def test_a_path_that_is_not_utf8_is_handed_to_python(self):
        with tempfile.TemporaryDirectory() as scratch:
            settings = os.fsencode(scratch) + b"/s\xff.json"
            argv = [os.fsencode(binary_path(BINARY)), settings, os.fsencode(scratch), b"python3"]
            result = subprocess.run(argv, capture_output=True)
            self.assertEqual(result.returncode, 127)
            self.assertEqual(os.listdir(scratch), [])

    def test_fuzz(self):
        generator = random.Random(FUZZ_SEED)
        for number in range(FUZZ_CASES):
            case = FuzzCase(generator)
            with self.subTest(number=number, text=case.text[:200], argv=case.argv):
                self.assert_same(
                    case.setup, case.argv, hooks_dir=case.hooks_dir, python=case.python
                )


class FuzzCase:
    """One random settings.json, mode and set of old backups."""

    def __init__(self, generator):
        self.random = generator
        self.hooks_dir = generator.choice(
            [None, "/opt/brew/libexec/hooks", "/x/my hooks", "~/.claude/scripts/hooks"]
        )
        self.python = generator.choice(["/usr/bin/python3", "python3", "/a b/py'thon", ""])
        self.argv = generator.choice([MERGE, MERGE, REMOVE, REMOVE_BARE])
        self.text = self.document()
        self.stamps = [str(generator.randrange(1, 50)) for _ in range(generator.randrange(0, 8))]

    def setup(self, work):
        if self.random_flag_missing():
            home_of(work).mkdir(parents=True)
        else:
            write_bytes(settings_of(work), self.text.encode("utf-8", "surrogatepass"))
        for stamp in self.stamps:
            write_bytes(settings_of(work).with_name(f"settings.json.bak.{stamp}"), stamp.encode())

    def random_flag_missing(self):
        return self.text == ""

    def document(self):
        choice = self.random.random()
        if choice < 0.05:
            return ""
        text = self.dict_text(self.top_pairs(), 0)
        if choice < 0.12:
            return text[: self.random.randrange(0, len(text))]
        if choice < 0.18:
            return text.replace("\n", "\r\n")
        return text

    def top_pairs(self):
        pairs = [("hooks", self.hooks_text())]
        if self.random.random() < 0.4:
            pairs.append(("env", self.env_text()))
        for _ in range(self.random.randrange(0, 4)):
            pairs.append((self.key(), self.value(0)))
        if self.random.random() < 0.15:
            pairs.append(("hooks", self.hooks_text()))
        self.random.shuffle(pairs)
        return pairs

    def env_text(self):
        value = self.random.choice(['"off"', '"OFF "', '"on"', "1", "null", '"\\toff\\n"'])
        return '{"CONTEXT_GUARD_BASH_WRAP": ' + value + "}"

    def hooks_text(self):
        if self.random.random() < 0.08:
            return self.random.choice(["[]", "null", '"x"', "{}"])
        events = self.random.sample(EVENTS, self.random.randrange(0, len(EVENTS) + 1))
        return self.dict_text([(event, self.entries_text()) for event in events], 1)

    def entries_text(self):
        if self.random.random() < 0.08:
            return self.random.choice(["{}", "3", '"x"'])
        entries = [self.entry_text() for _ in range(self.random.randrange(0, 4))]
        return "[" + ", ".join(entries) + "]"

    def entry_text(self):
        if self.random.random() < 0.08:
            return self.random.choice(["1", '"e"', "null", '{"hooks": 2}'])
        pairs = []
        if self.random.random() < 0.7:
            pairs.append(
                (
                    "matcher",
                    json.dumps(
                        self.random.choice(
                            ["Bash", "Bash|Read", "Read", "mcp__.*", "compact", "idle_prompt"]
                        )
                    ),
                )
            )
        hooks = [self.hook_text() for _ in range(self.random.randrange(0, 3))]
        pairs.append(("hooks", "[" + ", ".join(hooks) + "]"))
        return self.dict_text(pairs, 3)

    def hook_text(self):
        command = self.command()
        pairs = [
            ("type", '"command"'),
            ("command", json.dumps(command, ensure_ascii=self.random.random() < 0.5)),
        ]
        if self.random.random() < 0.5:
            pairs.append(("timeout", str(self.random.choice([10, 15, 30, 1.5]))))
        return self.dict_text(pairs, 4)

    def command(self):
        script = self.random.choice(OUR_SCRIPTS + ("other-hook", "context-guard.py"))
        folder = self.random.choice(
            [
                "~/.claude/scripts/hooks",
                "/Users/x/.claude/scripts/hooks",
                "/opt/brew/Cellar/context-guard/1.0/libexec/hooks",
                "/x/my hooks",
                "/somewhere/else",
                "/x/my hooks/",
            ]
        )
        template = self.random.choice(
            [
                "python3 {path}",
                "/usr/bin/python3 -S {path}",
                "{path}",
                "[ -f {qpath} ] || exit 0; exec python3 {qpath}",
                "[ -f {qpath} ] || exit 0; exec python3 -S {qpath} extra",
                "bash -c '{path}'",
                'python3 "{path}',
                "echo hi",
                COMPILED_ONLY.format(binary="{qpath}", call="{qpath}"),
                COMPILED_ONLY.format(binary="{path}", call="{path}"),
                COMPILED_ONLY.format(binary="{qpath}", call="/other/ctxwarn"),
                COMPILED_ONLY.format(binary="{qpath}", call="{qpath} extra"),
                COMPILED_ONLY.format(binary="{qpath}", call="{qpath}").replace("exit 0", "exit 1"),
            ]
        )
        path = f"{folder}/{script}"
        quoted = "'" + path.replace("'", "'\"'\"'") + "'"
        return template.replace("{qpath}", quoted).replace("{path}", path)

    def value(self, depth):
        kind = self.random.random()
        if depth > 3 or kind < 0.45:
            return self.scalar()
        if kind < 0.7:
            items = [self.value(depth + 1) for _ in range(self.random.randrange(0, 4))]
            return "[" + ", ".join(items) + "]"
        pairs = [(self.key(), self.value(depth + 1)) for _ in range(self.random.randrange(0, 4))]
        return self.dict_text(pairs, depth + 2)

    def scalar(self):
        return self.random.choice(
            [
                "true",
                "false",
                "null",
                "0",
                "-0",
                "-0.0",
                "1.0",
                "1e400",
                "-1e400",
                "3.14",
                "12345678901234567890123",
                "1E-5",
                "NaN",
                "Infinity",
                "2.5e+3",
                json.dumps(self.word()),
                json.dumps(self.word(), ensure_ascii=False),
                '"\\ud800"',
                '"x\\udfffy"',
                '"\\ud83d\\ude00"',
                '"tab\\there"',
            ]
        )

    def key(self):
        return self.random.choice(
            ["a", "model", "permissions", "\u00e9t\u00e9", "\\u0041", "k k", "hooks2", "\\ud800"]
        )

    def word(self):
        letters = 'ab \u00e9\u65e5\U0001f600"\\\n\x00\x1f\u2028'
        return "".join(self.random.choice(letters) for _ in range(self.random.randrange(0, 8)))

    def dict_text(self, pairs, depth):
        space = self.random.choice(["", " ", "\n" + "  " * depth, "\t"])
        body = ("," + space).join(f"{self.key_text(key)}:{space}{value}" for key, value in pairs)
        return "{" + space + body + space + "}"

    def key_text(self, key):
        return '"' + key + '"' if key.startswith("\\") else json.dumps(key, ensure_ascii=False)


if __name__ == "__main__":
    unittest.main()
