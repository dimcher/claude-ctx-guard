"""Tests for the idle-compact, calibrate-thresholds and session-snapshot review fixes."""

import importlib.machinery
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parent))

from isolated_home import IsolatedHome

HOOKS_DIR = Path(__file__).parent.parent / "hooks"
DOCS_DIR = Path(__file__).parent.parent / "docs"
ISOLATED_HOME = IsolatedHome()
PADDING_BYTES = 3_000_000


def setUpModule():
    ISOLATED_HOME.start()


def tearDownModule():
    ISOLATED_HOME.stop()


def load_hook(name):
    spec = importlib.util.spec_from_loader(
        name, importlib.machinery.SourceFileLoader(name, str(HOOKS_DIR / name))
    )
    mod = importlib.util.module_from_spec(spec)
    with patch.object(sys, "argv", [name]):
        spec.loader.exec_module(mod)
    return mod


def usage(tokens, **extra):
    return {"type": "assistant", "message": {"usage": {"input_tokens": tokens, **extra}}}


def boundary():
    return {"type": "system", "subtype": "compact_boundary"}


def summary():
    return {"type": "user", "isCompactSummary": True}


def attachment():
    return {"type": "attachment"}


def padding_line():
    return {"type": "ai-title", "title": "x" * 1000}


def padding(total_bytes=PADDING_BYTES):
    return [padding_line() for _ in range(total_bytes // 1000)]


def write_lines(entries):
    path = os.path.join(tempfile.mkdtemp(), "t.jsonl")
    with open(path, "w") as handle:
        for entry in entries:
            handle.write(json.dumps(entry) + "\n")
    return path


class TestEchoIsGone(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_confirming_a_compact_never_types_into_the_terminal(self):
        path = write_lines([usage(20000)])
        with (
            patch.object(self.mod, "run_iterm") as run_iterm,
            patch.object(self.mod, "notify_macos"),
            patch.object(self.mod, "reset_misses"),
            patch.object(self.mod, "log"),
            patch.object(self.mod, "_record_worker_outcome"),
        ):
            self.mod.record_confirmed("s1", path, "/dev/ttys001", {"tokens": 90000})
        run_iterm.assert_not_called()


def boundary_with_post(post):
    return {
        **boundary(),
        "compactMetadata": {"trigger": "manual", "preTokens": 180000, "postTokens": post},
    }


class TestPostCompactTokens(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_reads_the_boundary_when_no_turn_followed_the_compact(self):
        path = write_lines([usage(180000), boundary_with_post(31000), summary()])
        assert self.mod.post_compact_tokens(path) == 31000
        assert self.mod.context_tokens(path) == 0

    def test_prefers_the_first_turn_after_the_compact(self):
        path = write_lines([usage(180000), boundary_with_post(31000), usage(33000)])
        assert self.mod.post_compact_tokens(path) == 33000

    def test_is_zero_for_a_boundary_without_metadata(self):
        path = write_lines([usage(180000), boundary()])
        assert self.mod.post_compact_tokens(path) == 0

    def test_a_confirmed_compact_logs_the_size_it_shrank_to(self):
        path = write_lines([usage(180000), boundary_with_post(31000), summary()])
        with (
            patch.object(self.mod, "notify_macos") as notify,
            patch.object(self.mod, "reset_misses"),
            patch.object(self.mod, "log") as log,
            patch.object(self.mod, "_record_worker_outcome") as outcome,
        ):
            self.mod.record_confirmed("s1", path, "/dev/ttys001", {"tokens": 180000})
        assert log.call_args[0][0]["post_tokens"] == 31000
        assert outcome.call_args.kwargs["post_tokens"] == 31000
        assert "180k → 31k" in notify.call_args[0][1]


@unittest.skipIf(os.name == "nt", "the iTerm2 path is macOS only")
class TestCompactSessionNow(unittest.TestCase):
    STARTED = 1_800_000_000.0

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def session(self, pid, session_id="abc", started=STARTED):
        return {"pid": pid, "sessionId": session_id, "startedAt": started * 1000}

    def sessions_dir(self, *entries):
        folder = tempfile.mkdtemp()
        for entry in entries:
            Path(folder, f"{entry['pid']}.json").write_text(json.dumps(entry))
        return folder

    def facts(self, command="claude", started=STARTED):
        def by_pid(pid):
            return {"tty": f"ttys{pid % 100:03d}", "started": started, "command": command}

        return by_pid

    def run_now(self, folder, screens, facts=None):
        with (
            patch.object(self.mod, "CLAUDE_SESSIONS_DIR", folder),
            patch.object(self.mod, "process_facts", side_effect=facts or self.facts()),
            patch.object(self.mod, "run_iterm", side_effect=screens) as run_iterm,
            patch.object(self.mod, "log") as log,
        ):
            result = self.mod.compact_session_now("abc")
        return result, run_iterm, log

    def test_types_compact_into_the_tab_of_that_session(self):
        folder = self.sessions_dir(self.session(4204), self.session(99, "other"))
        result, run_iterm, log = self.run_now(folder, ["❯ \n", "sent"])
        assert result == "sent"
        assert run_iterm.call_args_list[-1][0][:2] == ("/dev/ttys004", "send")
        assert log.call_args[0][0]["outcome"] == "sent"

    def test_does_not_type_over_text_in_the_prompt(self):
        folder = self.sessions_dir(self.session(4204))
        result, run_iterm, _ = self.run_now(folder, ["❯ half typed\n"])
        assert result == "prompt-not-empty"
        assert run_iterm.call_count == 1

    def test_a_session_without_a_terminal_is_reported(self):
        folder = self.sessions_dir(self.session(99, "other"))
        result, run_iterm, _ = self.run_now(folder, [])
        assert result == "no-terminal"
        run_iterm.assert_not_called()

    def test_a_session_continued_under_a_new_id_is_found_by_its_old_id(self):
        resumed = {**self.session(4204, "newid"), "formerNames": [{"sessionId": "abc"}]}
        folder = self.sessions_dir(resumed)
        result, run_iterm, _ = self.run_now(folder, ["❯ \n", "sent"])
        assert result == "sent"
        assert run_iterm.call_args_list[-1][0][:2] == ("/dev/ttys004", "send")

    def test_a_reused_pid_that_is_not_claude_is_not_trusted(self):
        folder = self.sessions_dir(self.session(4204))
        result, run_iterm, _ = self.run_now(folder, [], facts=self.facts(command="zsh"))
        assert result == "no-terminal"
        run_iterm.assert_not_called()

    def test_a_claude_started_at_another_time_is_not_trusted(self):
        folder = self.sessions_dir(self.session(4204))
        later = self.facts(started=self.STARTED + 3600)
        result, run_iterm, _ = self.run_now(folder, [], facts=later)
        assert result == "no-terminal"
        run_iterm.assert_not_called()

    def test_two_live_terminals_for_one_session_type_nothing(self):
        folder = self.sessions_dir(self.session(4204), self.session(4205))
        result, run_iterm, _ = self.run_now(folder, [])
        assert result == "several-terminals"
        run_iterm.assert_not_called()

    def test_iterm_not_running_is_not_reported_as_text_in_the_prompt(self):
        folder = self.sessions_dir(self.session(4204))
        result, run_iterm, _ = self.run_now(folder, ["no-iterm"])
        assert result == "no-iterm"
        assert run_iterm.call_count == 1

    def test_elapsed_time_from_ps_is_read_in_all_its_forms(self):
        assert self.mod.elapsed_seconds("03:04") == 184
        assert self.mod.elapsed_seconds("02:03:04") == 7384
        assert self.mod.elapsed_seconds("5-02:03:04") == 5 * 86400 + 7384

    def test_every_outcome_has_a_plain_reply(self):
        outcomes = (
            "sent",
            "no-terminal",
            "several-terminals",
            "no-iterm",
            "no-match",
            "iterm-timeout",
        )
        for outcome in (*outcomes, "prompt-not-empty", "background-work", "send-failed"):
            assert outcome in self.mod.PANEL_REPLIES


@unittest.skipIf(os.name != "nt", "the terminal-window path is Windows only")
class TestWindowsCompactSession(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def session(self, pid, session_id="abc"):
        return {"pid": pid, "sessionId": session_id, "startedAt": 1_800_000_000_000}

    def sessions_dir(self, *entries):
        folder = tempfile.mkdtemp()
        for entry in entries:
            Path(folder, f"{entry['pid']}.json").write_text(json.dumps(entry))
        return folder

    def run_now(self, folder, handle=12345, send=True):
        with (
            patch.object(self.mod, "CLAUDE_SESSIONS_DIR", folder),
            patch.object(self.mod, "windows_terminal_handle", return_value=handle) as find,
            patch.object(self.mod, "windows_send_compact", return_value=send) as send_keys,
            patch.object(self.mod, "log"),
        ):
            result = self.mod.compact_session_now("abc")
        return result, find, send_keys

    def test_types_compact_into_the_session_terminal(self):
        folder = self.sessions_dir(self.session(4204), self.session(99, "other"))
        result, find, send_keys = self.run_now(folder)
        assert result == "sent"
        assert find.call_args[0][0] == 4204
        assert send_keys.call_args[0][0] == 12345

    def test_a_session_without_a_file_is_not_open_in_a_terminal(self):
        folder = self.sessions_dir(self.session(99, "other"))
        result, find, send_keys = self.run_now(folder)
        assert result == "no-terminal"
        find.assert_not_called()
        send_keys.assert_not_called()

    def test_no_window_handle_means_no_terminal(self):
        folder = self.sessions_dir(self.session(4204))
        result, _, send_keys = self.run_now(folder, handle=None)
        assert result == "no-terminal"
        send_keys.assert_not_called()

    def test_a_failed_send_is_reported(self):
        folder = self.sessions_dir(self.session(4204))
        result, _, _ = self.run_now(folder, send=False)
        assert result == "send-failed"


class TestSessionBaseTokens(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def base(self, entries):
        return self.mod.session_base_tokens(write_lines(entries))

    def test_first_usage_of_the_file_when_the_tail_holds_no_marker(self):
        entries = [usage(20000), *padding(), usage(90000), usage(95000)]
        assert self.base(entries) == 20000

    def test_usage_after_a_compact_that_is_older_than_the_tail(self):
        entries = [usage(50000), boundary(), summary(), usage(20000), *padding(), usage(90000)]
        assert self.base(entries) == 20000

    def test_boundary_attachment_summary_count_as_one_compact(self):
        entries = [
            usage(50000),
            boundary(),
            attachment(),
            summary(),
            usage(20000),
            *padding(),
            usage(90000),
        ]
        assert self.base(entries) == 20000

    def test_last_of_several_compacts_wins(self):
        entries = [
            usage(10000),
            boundary(),
            summary(),
            usage(30000),
            *padding(),
            boundary(),
            attachment(),
            summary(),
            usage(40000),
            usage(95000),
        ]
        assert self.base(entries) == 40000

    def test_marker_inside_the_tail_still_works(self):
        entries = [usage(50000), *padding(), boundary(), summary(), usage(25000), usage(95000)]
        assert self.base(entries) == 25000

    def test_many_marker_words_on_few_long_lines_parse_each_line_once(self):
        mention = "compact_boundary isCompactSummary " * 100
        heavy = {"type": "user", "message": {"content": mention * 15}}
        entries = [usage(20000), *[heavy] * 20, usage(90000)]
        path = write_lines(entries)
        started = time.monotonic()
        with patch.object(self.mod, "parse_entry", wraps=self.mod.parse_entry) as parsed:
            base = self.mod.session_base_tokens(path)
        assert base == 20000
        assert parsed.call_count < 100
        assert time.monotonic() - started < 2

    def test_marker_word_inside_ordinary_text_is_not_a_marker(self):
        text = {
            "type": "user",
            "message": {"content": "talk about compact_boundary and isCompactSummary"},
        }
        assert self.base([usage(20000), text, usage(30000)]) == 20000

    def test_a_line_longer_than_one_scan_chunk_is_read_whole(self):
        long_line = {"type": "ai-title", "title": "y" * 5000}
        entries = [usage(50000), boundary(), summary(), usage(20000), long_line, usage(90000)]
        with patch.object(self.mod, "BASE_SCAN_CHUNK_BYTES", 700):
            assert self.base(entries) == 20000

    def test_small_scan_chunks_find_a_marker_far_from_the_end(self):
        entries = [usage(50000), boundary(), summary(), usage(20000), *padding(20000), usage(90000)]
        with patch.object(self.mod, "BASE_SCAN_CHUNK_BYTES", 3000):
            assert self.base(entries) == 20000

    def test_file_without_usage_has_base_zero(self):
        assert self.base([padding_line()]) == 0

    def test_empty_file_has_base_zero(self):
        assert self.base([]) == 0


class TestScreenTravelsThroughAFile(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def run_with_stub(self, action, expected):
        seen = {}

        def fake_run(argv, **kwargs):
            seen["argv"] = list(argv)
            path = argv[5]
            seen["content"] = Path(path).read_bytes() if path else None
            seen["exists_during"] = bool(path) and os.path.exists(path)
            return subprocess.CompletedProcess(argv, 0, stdout="sent\n", stderr="")

        with (
            patch.object(self.mod, "iterm_app_path", return_value="/Apps/iTerm.app"),
            patch.object(self.mod.subprocess, "run", side_effect=fake_run),
        ):
            result = self.mod.run_iterm("/dev/ttys001", action, expected)
        return result, seen

    def test_a_huge_screen_is_not_an_argv_element(self):
        screen = ("scrollback line\n" * 400_000) + "❯"
        _, seen = self.run_with_stub("send", screen)
        assert all(len(part) < 100_000 for part in seen["argv"][5:])
        assert seen["content"] == screen.encode("utf-8")

    def test_the_file_exists_during_the_call_and_is_removed_after(self):
        _, seen = self.run_with_stub("send", "❯")
        assert seen["exists_during"]
        assert not os.path.exists(seen["argv"][5])

    def test_a_read_passes_no_file(self):
        _, seen = self.run_with_stub("read", "")
        assert seen["argv"][5] == ""

    def test_the_osascript_answer_is_returned_without_its_newline(self):
        result, _ = self.run_with_stub("send", "❯")
        assert result == "sent"

    def test_the_file_is_removed_when_osascript_fails(self):
        paths = []

        def failing_run(argv, **kwargs):
            paths.append(argv[5])
            raise subprocess.TimeoutExpired(argv, 10)

        with (
            patch.object(self.mod, "iterm_app_path", return_value=""),
            patch.object(self.mod.subprocess, "run", side_effect=failing_run),
        ):
            with self.assertRaises(subprocess.TimeoutExpired):
                self.mod.run_iterm("/dev/ttys001", "send", "❯")
        assert not os.path.exists(paths[0])

    def test_the_app_path_is_the_last_argument(self):
        _, seen = self.run_with_stub("read", "")
        assert seen["argv"][6] == "/Apps/iTerm.app"
        assert len(seen["argv"]) == 7


PS_TABLE = """    1     0 ??       /sbin/launchd
  100     1 ??       /Users/me/Applications/iTerm.app/Contents/MacOS/iTerm2
  101   100 ??       /usr/libexec/iTermServer-3.6
  102   101 ttys004  /usr/bin/login
  103   102 ttys004  claude
  200     1 ??       /Applications/iTerm.app/Contents/MacOS/iTerm2
  300     1 ttys009  /usr/bin/tmux
  bad line
"""


class TestWhichITermOwnsTheTty(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def app_path(self, tty, table=PS_TABLE):
        done = subprocess.CompletedProcess([], 0, stdout=table, stderr="")
        with patch.object(self.mod.subprocess, "run", return_value=done):
            return self.mod.iterm_app_path(tty)

    def test_the_bundle_up_the_parent_chain_is_chosen(self):
        assert self.app_path("/dev/ttys004") == "/Users/me/Applications/iTerm.app"

    def test_a_chain_that_misses_iterm_gives_no_path(self):
        assert self.app_path("/dev/ttys009") == ""

    def test_an_unknown_tty_gives_no_path(self):
        assert self.app_path("/dev/ttys777") == ""

    def test_a_parent_loop_ends(self):
        assert self.app_path("/dev/ttys1", "5 6 ttys1 a\n6 5 ttys1 b\n") == ""

    def test_a_missing_ps_gives_no_path(self):
        with patch.object(self.mod.subprocess, "run", side_effect=FileNotFoundError):
            assert self.mod.iterm_app_path("/dev/ttys004") == ""

    def test_a_ps_timeout_gives_no_path(self):
        timeout = subprocess.TimeoutExpired(["ps"], 5)
        with patch.object(self.mod.subprocess, "run", side_effect=timeout):
            assert self.mod.iterm_app_path("/dev/ttys004") == ""

    def test_undecodable_ps_output_gives_no_path(self):
        with patch.object(self.mod.subprocess, "run", side_effect=ValueError("bad")):
            assert self.mod.iterm_app_path("/dev/ttys004") == ""

    def test_ps_is_called_with_a_timeout_and_replacement_decoding(self):
        done = subprocess.CompletedProcess([], 0, stdout="", stderr="")
        with patch.object(self.mod.subprocess, "run", return_value=done) as run:
            self.mod.iterm_app_path("/dev/ttys004")
        assert run.call_args.kwargs["timeout"] == 5
        assert run.call_args.kwargs["errors"] == "replace"

    def test_the_tty_matches_with_or_without_the_dev_prefix(self):
        table = self.mod.parse_process_table(PS_TABLE)
        assert self.mod.bundle_for_tty(table, "ttys004") == "/Users/me/Applications/iTerm.app"
        assert self.mod.bundle_for_tty(table, "/dev/ttys004") == "/Users/me/Applications/iTerm.app"

    def locate(self, table_text, probe_yes=()):
        table = self.mod.parse_process_table(table_text)
        with patch.object(
            self.mod, "bundle_has_tty", side_effect=lambda bundle, tty: bundle in probe_yes
        ):
            return self.mod.locate_bundle("/dev/ttys004", table)

    def test_a_broken_chain_with_one_running_bundle_uses_it(self):
        table = "100 1 ?? /A/iTerm.app/Contents/MacOS/iTerm2\n102 999 ttys004 /usr/bin/login\n"
        assert self.locate(table) == ("/A/iTerm.app", "single")

    def test_a_broken_chain_with_several_bundles_probes_each(self):
        table = (
            "100 1 ?? /A/iTerm.app/Contents/MacOS/iTerm2\n"
            "101 1 ?? /B/iTerm.app/Contents/MacOS/iTerm2\n"
            "102 999 ttys004 /usr/bin/login\n"
        )
        assert self.locate(table, probe_yes=("/B/iTerm.app",)) == ("/B/iTerm.app", "probe")

    def test_several_bundles_and_no_probe_hit_is_unresolved(self):
        table = (
            "100 1 ?? /A/iTerm.app/Contents/MacOS/iTerm2\n"
            "101 1 ?? /B/iTerm.app/Contents/MacOS/iTerm2\n"
        )
        assert self.locate(table) == ("", "unresolved")

    def test_no_bundle_running_is_none(self):
        assert self.locate("102 999 ttys004 /usr/bin/login\n") == ("", "none")

    def test_the_probe_is_read_only_and_bounded(self):
        done = subprocess.CompletedProcess([], 0, stdout="yes\n", stderr="")
        with patch.object(self.mod.subprocess, "run", return_value=done) as run:
            assert self.mod.bundle_has_tty("/A/iTerm.app", "/dev/ttys004")
        argv = run.call_args.args[0]
        assert argv[3:] == ["/dev/ttys004", "/A/iTerm.app"]
        assert run.call_args.kwargs["timeout"] == 5
        assert "write text" not in self.mod.ITERM_PROBE_SCRIPT

    def test_a_probe_timeout_counts_as_no(self):
        with patch.object(
            self.mod.subprocess, "run", side_effect=subprocess.TimeoutExpired(["o"], 5)
        ):
            assert not self.mod.bundle_has_tty("/A/iTerm.app", "/dev/ttys004")

    def test_the_route_is_logged_only_for_fallbacks(self):
        table = "100 1 ?? /A/iTerm.app/Contents/MacOS/iTerm2\n102 999 ttys004 /usr/bin/login\n"
        done = subprocess.CompletedProcess([], 0, stdout=table, stderr="")
        with (
            patch.object(self.mod.subprocess, "run", return_value=done),
            patch.object(self.mod, "log") as log,
        ):
            assert self.mod.iterm_app_path("/dev/ttys004") == "/A/iTerm.app"
        log.assert_called_once_with(
            {"result": "iterm-bundle", "via": "single", "app": "/A/iTerm.app"}
        )

    def test_the_script_addresses_the_app_by_the_argument(self):
        assert "tell application appPath" in self.mod.ITERM_SCRIPT
        assert 'tell application "iTerm2"' not in self.mod.ITERM_SCRIPT


class TestEndedSessions(unittest.TestCase):
    STARTED = 1_800_000_000.0

    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def setUp(self):
        self.folder = tempfile.mkdtemp()
        self.state = tempfile.mkdtemp()
        self.ended_path = os.path.join(self.state, "ended-sessions.json")
        for name, value in (("STATE_DIR", self.state), ("ENDED_PATH", self.ended_path)):
            patcher = patch.object(self.mod, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def saved(self):
        return json.loads(Path(self.ended_path).read_text())

    def write(self, pid, current, former=(), started=None):
        body = {
            "pid": pid,
            "sessionId": current,
            "startedAt": self.STARTED * 1000 if started is None else started,
            "formerNames": [{"name": "n", "sessionId": sid} for sid in former],
        }
        Path(self.folder, f"{pid}.json").write_text(json.dumps(body))

    def ended(self, session_id, alive=(4001,), command="claude"):
        def facts(pid):
            if pid not in alive:
                return None
            return {"tty": "ttys001", "started": self.STARTED, "command": command}

        with (
            patch.object(self.mod, "CLAUDE_SESSIONS_DIR", self.folder),
            patch.object(self.mod, "process_facts", side_effect=facts),
        ):
            return self.mod.session_has_ended(session_id)

    def attempt(self, session_id):
        """The worker's last check before it types, with a terminal that still runs Claude."""
        with (
            patch.object(self.mod, "session_left_terminal", return_value=False),
            patch.object(self.mod, "active_pause", return_value=None),
            patch.object(self.mod, "attempt_compact", return_value=("sent", {})) as typed,
            patch.object(self.mod, "CLAUDE_SESSIONS_DIR", self.folder),
            patch.object(
                self.mod,
                "process_facts",
                return_value={"tty": "ttys001", "started": self.STARTED, "command": "claude"},
            ),
        ):
            result, _ = self.mod.attempt_if_still_there(session_id, "ttys001", 4001)
        return result, typed.called

    def test_nothing_is_typed_after_clear_replaced_the_session(self):
        self.write(4001, "new", ["old"])
        assert self.attempt("old") == ("session-gone", False)

    def test_the_session_still_in_the_terminal_is_compacted(self):
        self.write(4001, "new", ["old"])
        assert self.attempt("new") == ("sent", True)

    def test_a_state_entry_with_a_bad_time_counts_as_very_old(self):
        for bad in ("yesterday", None, [], True):
            with self.subTest(bad=bad):
                assert self.mod.entry_time({"ts": bad}) == 0
        assert self.mod.entry_time("not an entry") == 0
        assert self.mod.entry_time({"ts": 5}) == 5

    def test_a_former_id_of_a_live_process_has_ended(self):
        self.write(4001, "new", ["old"])
        assert self.ended("old")

    def test_the_current_id_has_not_ended(self):
        self.write(4001, "new", ["old"])
        assert not self.ended("new")

    def test_a_dead_process_ends_nothing(self):
        self.write(4001, "new", ["old"])
        assert not self.ended("old", alive=())

    def test_a_reused_pid_that_is_not_claude_ends_nothing(self):
        self.write(4001, "new", ["old"])
        assert not self.ended("old", command="zsh")

    def test_an_id_current_in_another_live_process_has_not_ended(self):
        self.write(4001, "new", ["old"])
        self.write(4002, "old")
        assert not self.ended("old", alive=(4001, 4002))

    def test_a_missing_folder_changes_nothing(self):
        shutil.rmtree(self.folder)
        assert not self.ended("old")

    def test_a_bad_file_changes_nothing(self):
        Path(self.folder, "1.json").write_text("{nope")
        assert not self.ended("old")

    def test_no_id_changes_nothing(self):
        assert not self.ended(None)
        assert not self.ended("")

    def test_a_detected_ended_id_is_saved(self):
        self.write(4001, "new", ["old"])
        assert self.ended("old")
        assert list(self.saved()) == ["old"]

    def test_a_saved_id_stays_ended_after_its_process_exits(self):
        self.write(4001, "new", ["old"])
        assert self.ended("old")
        assert self.ended("old", alive=())

    def test_a_saved_id_older_than_a_day_is_not_ended(self):
        Path(self.ended_path).write_text(json.dumps({"old": int(time.time()) - 25 * 3600}))
        assert not self.ended("old", alive=())

    def test_an_id_that_becomes_current_again_is_forgotten(self):
        Path(self.ended_path).write_text(json.dumps({"old": int(time.time())}))
        self.write(4002, "old")
        assert not self.ended("old", alive=(4002,))
        assert self.saved() == {}

    def test_a_bad_saved_file_changes_nothing(self):
        Path(self.ended_path).write_text("{nope")
        assert not self.ended("old", alive=())

    def test_nothing_is_written_when_nothing_changes(self):
        assert not self.ended("old", alive=())
        assert not os.path.exists(self.ended_path)

    def test_ps_is_bounded_in_time_and_failures_mean_no_facts(self):
        with patch.object(
            self.mod.subprocess, "run", side_effect=subprocess.TimeoutExpired(["ps"], 5)
        ):
            assert self.mod.process_facts(4001) is None
        with patch.object(self.mod.subprocess, "run", side_effect=ValueError("x")):
            assert self.mod.process_facts(4001) is None

    def test_the_idle_run_queues_no_compact_for_an_ended_session(self):
        payload = {"notification_type": "idle_prompt", "session_id": "old", "transcript_path": "/x"}
        with (
            patch.object(self.mod, "close_lost_outcomes"),
            patch.object(self.mod, "context_tokens", return_value=99999),
            patch.object(self.mod, "measure_regret"),
            patch.object(self.mod, "needs_compact", return_value=True),
            patch.object(self.mod, "session_has_ended", return_value=True),
            patch.object(self.mod, "record_session_outcome"),
            patch.object(self.mod, "maybe_auto_calibrate"),
            patch.object(self.mod, "queue_compact") as queue,
            patch.object(self.mod, "log"),
        ):
            self.mod.run(payload)
        queue.assert_not_called()


class TestAutoCalibrateCooldown(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.mod.SESSION_OUTCOMES_PATH = os.path.join(self.tmpdir, "outcomes.jsonl")
        self.mod.CALIBRATE_PATH = os.path.join(self.tmpdir, "calibrated.json")
        with open(self.mod.SESSION_OUTCOMES_PATH, "w") as handle:
            for _ in range(10):
                handle.write(json.dumps({"ts": time.time()}) + "\n")
        self.env = {k: v for k, v in os.environ.items() if k != "IDLE_COMPACT_AUTO_CALIBRATE"}

    def run_twice(self):
        with (
            patch.dict(os.environ, self.env, clear=True),
            patch.object(self.mod, "log", lambda entry: None),
            patch.object(self.mod.subprocess, "Popen") as popen,
        ):
            self.mod.maybe_auto_calibrate()
            self.mod.maybe_auto_calibrate()
        return popen

    def write_outcomes(self, records):
        with open(self.mod.SESSION_OUTCOMES_PATH, "w") as handle:
            for record in records:
                handle.write(json.dumps({"ts": time.time(), **record}) + "\n")

    def test_snapshot_records_do_not_count_toward_the_trigger(self):
        self.write_outcomes([{"source": "session-snapshot"}] * 7 + [{"source": "stop-hook"}] * 7)
        assert self.run_twice().call_count == 0

    def test_real_records_still_trigger_among_snapshots(self):
        self.write_outcomes([{"source": "session-snapshot"}] * 9 + [{}] * 5)
        assert self.run_twice().call_count == 1

    def test_too_few_real_records_among_snapshots_do_not_trigger(self):
        self.write_outcomes([{"source": "session-snapshot"}] * 9 + [{}] * 4)
        assert self.run_twice().call_count == 0

    def test_a_run_that_writes_nothing_still_starts_the_cooldown(self):
        assert self.run_twice().call_count == 1

    def test_the_attempt_stamp_sits_next_to_the_calibrated_file(self):
        self.run_twice()
        assert os.path.exists(os.path.join(self.tmpdir, "calibrate-attempt"))

    def test_an_attempt_older_than_a_day_lets_the_next_run_through(self):
        stamp = os.path.join(self.tmpdir, "calibrate-attempt")
        Path(stamp).write_text("")
        old = time.time() - 2 * 86400
        os.utime(stamp, (old, old))
        with (
            patch.dict(os.environ, self.env, clear=True),
            patch.object(self.mod, "log", lambda entry: None),
            patch.object(self.mod.subprocess, "Popen") as popen,
        ):
            self.mod.maybe_auto_calibrate()
        popen.assert_called_once()

    def test_a_fresh_calibrated_file_still_blocks(self):
        Path(self.mod.CALIBRATE_PATH).write_text("{}")
        assert self.run_twice().call_count == 0


class TestCeilingDocsMatchTheCode(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def test_a_window_trigger_never_lowers_the_configured_ceiling(self):
        with patch.dict(os.environ, {"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "150000"}):
            assert self.mod.effective_ceiling(60000, 150000) == 150000

    def test_the_doc_does_not_promise_a_ceiling_below_claude_codes_own_point(self):
        text = (DOCS_DIR / "idle-compact.md").read_text()
        assert "kept 20K below" not in text
        assert "never lowers" in text


class TestSessionSnapshot(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.mkdtemp()
        self.state = Path(self.home) / ".claude" / "context-guard"
        self.outcomes = self.state / "session-outcomes.jsonl"
        self.log = self.state / "log.jsonl"

    def stop(self, entries, session_id="s1", cwd="/work"):
        transcript = write_lines(entries)
        payload = {"transcript_path": transcript, "session_id": session_id, "cwd": cwd}
        subprocess.run(
            [sys.executable, str(HOOKS_DIR / "session-snapshot")],
            input=json.dumps(payload),
            text=True,
            capture_output=True,
            timeout=20,
            env={"HOME": self.home, "PATH": os.environ.get("PATH", "/usr/bin:/bin")},
        )

    def records(self):
        if not self.outcomes.exists():
            return []
        return [json.loads(line) for line in self.outcomes.read_text().splitlines() if line.strip()]

    def log_rows(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines() if line.strip()]

    def test_every_stop_of_one_session_keeps_one_record(self):
        for tokens in (10000, 20000, 30000):
            self.stop([usage(tokens)])
        assert len(self.records()) == 1

    def test_the_record_holds_the_latest_token_count(self):
        self.stop([usage(10000)])
        self.stop([usage(10000), usage(45000)])
        assert self.records()[0]["tokens"] == 45000

    def test_each_session_gets_its_own_record(self):
        self.stop([usage(10000)], session_id="a")
        self.stop([usage(20000)], session_id="b")
        self.stop([usage(30000)], session_id="a")
        found = {record["session_id"]: record["tokens"] for record in self.records()}
        assert found == {"a": 30000, "b": 20000}

    def test_other_records_survive_an_update(self):
        self.state.mkdir(parents=True)
        other = {"ts": 1, "tokens": 5, "compacted": True, "decision": "sent", "session_id": "z"}
        self.outcomes.write_text(json.dumps(other) + "\n")
        self.stop([usage(10000)])
        self.stop([usage(20000)])
        assert other in self.records()

    def test_only_the_first_stop_of_a_session_logs(self):
        for tokens in (10000, 20000, 30000):
            self.stop([usage(tokens)])
        recorded = [row for row in self.log_rows() if row.get("result") == "recorded"]
        assert len(recorded) == 1

    def test_the_record_is_tagged_with_its_source(self):
        self.stop([usage(10000)])
        assert self.records()[0]["source"] == "session-snapshot"

    def test_output_tokens_are_not_counted(self):
        entry = usage(
            1000, cache_creation_input_tokens=2000, cache_read_input_tokens=3000, output_tokens=9999
        )
        self.stop([entry])
        assert self.records()[0]["tokens"] == 6000

    def test_a_compact_after_the_last_usage_means_zero(self):
        self.stop([usage(90000), boundary()])
        assert self.records()[0]["tokens"] == 0

    def test_a_compact_summary_after_the_last_usage_means_zero(self):
        self.stop([usage(90000), summary()])
        assert self.records()[0]["tokens"] == 0

    def test_usage_after_a_compact_counts(self):
        self.stop([usage(90000), boundary(), summary(), usage(25000)])
        assert self.records()[0]["tokens"] == 25000

    def test_sidechain_usage_is_ignored(self):
        sidechain = {**usage(99000), "isSidechain": True}
        self.stop([usage(20000), sidechain])
        assert self.records()[0]["tokens"] == 20000

    def test_a_usage_line_deeper_than_64k_is_found(self):
        long_line = {"type": "user", "message": {"content": "z" * 200_000}}
        self.stop([usage(20000), long_line])
        assert self.records()[0]["tokens"] == 20000

    def test_two_concurrent_first_stops_of_one_session_keep_one_record(self):
        for _ in range(5):
            self.outcomes.unlink(missing_ok=True)
            procs = [self.start_stop([usage(10000)]) for _ in range(2)]
            for proc in procs:
                proc.wait(timeout=30)
            assert len(self.records()) == 1

    def start_stop(self, entries, session_id="s1"):
        payload = {
            "transcript_path": write_lines(entries),
            "session_id": session_id,
            "cwd": "/work",
        }
        proc = subprocess.Popen(
            [sys.executable, str(HOOKS_DIR / "session-snapshot")],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            text=True,
            env={"HOME": self.home, "PATH": os.environ.get("PATH", "/usr/bin:/bin")},
        )
        proc.stdin.write(json.dumps(payload))
        proc.stdin.close()
        return proc

    def test_a_payload_without_a_session_id_writes_nothing(self):
        self.stop([usage(10000)], session_id="")
        assert self.records() == []

    def fill_outcomes(self, total_bytes):
        self.state.mkdir(parents=True, exist_ok=True)
        old = json.dumps({"ts": 1, "tokens": 5, "session_id": "old", "pad": "p" * 200})
        self.outcomes.write_text((old + "\n") * (total_bytes // (len(old) + 1) + 1))

    def test_a_large_outcomes_file_is_trimmed_before_a_new_record(self):
        self.fill_outcomes(1_200_000)
        self.stop([usage(10000)])
        assert self.outcomes.stat().st_size <= 524_288 + 1024
        assert self.records()[-1]["session_id"] == "s1"

    def test_a_large_outcomes_file_is_trimmed_when_a_record_is_replaced(self):
        self.stop([usage(10000)])
        self.fill_outcomes(1_200_000)
        self.stop([usage(10000)])
        self.stop([usage(20000)])
        assert self.outcomes.stat().st_size <= 524_288 + 1024
        assert self.records()[-1]["tokens"] == 20000

    def test_without_the_shared_modules_it_writes_nothing(self):
        lone = Path(tempfile.mkdtemp()) / "session-snapshot"
        lone.write_bytes((HOOKS_DIR / "session-snapshot").read_bytes())
        payload = {"transcript_path": write_lines([usage(10000)]), "session_id": "s1"}
        result = subprocess.run(
            [sys.executable, str(lone)],
            input=json.dumps(payload),
            text=True,
            capture_output=True,
            timeout=20,
            env={"HOME": self.home, "PATH": os.environ.get("PATH", "/usr/bin:/bin")},
        )
        assert (result.returncode, result.stdout) == (0, "")
        assert not self.outcomes.exists()

    def test_malformed_usage_counts_do_not_lose_the_record(self):
        entry = usage(1000, cache_read_input_tokens=None, cache_creation_input_tokens="x")
        self.stop([entry])
        assert self.records()[0]["tokens"] == 1000


class TestCalibrateIgnoresSnapshots(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("calibrate-thresholds")

    def snapshot(self, source="session-snapshot"):
        return {
            "ts": time.time(),
            "cwd": "/p",
            "tokens": 20000,
            "compacted": False,
            "source": source,
        }

    def decision(self, tokens):
        return {
            "ts": time.time(),
            "cwd": "/p",
            "tokens": tokens,
            "compacted": False,
            "threshold": 40000,
        }

    def test_snapshot_records_alone_calibrate_nothing(self):
        records = [self.snapshot() for _ in range(10)]
        assert self.mod.calibrate(records, previous_calibrated={}) == {}

    def test_legacy_stop_hook_records_alone_calibrate_nothing(self):
        records = [self.snapshot("stop-hook") for _ in range(10)]
        assert self.mod.calibrate(records, previous_calibrated={}) == {}

    def test_snapshots_do_not_move_the_result(self):
        decisions = [self.decision(t) for t in (50000, 55000, 60000, 90000, 100000)]
        plain = self.mod.calibrate(decisions, previous_calibrated={})["/p"]
        mixed = self.mod.calibrate(
            decisions + [self.snapshot() for _ in range(20)], previous_calibrated={}
        )["/p"]
        assert (mixed["compact_threshold"], mixed["ceiling"], mixed["session_count"]) == (
            plain["compact_threshold"],
            plain["ceiling"],
            plain["session_count"],
        )

    def test_records_without_a_token_count_are_ignored(self):
        records = [{"ts": time.time(), "cwd": "/p", "compacted": False} for _ in range(10)]
        assert self.mod.calibrate(records, previous_calibrated={}) == {}

    def test_records_with_a_non_numeric_token_count_are_ignored(self):
        records = [
            {"ts": time.time(), "cwd": "/p", "tokens": "lots", "compacted": False}
            for _ in range(10)
        ]
        assert self.mod.calibrate(records, previous_calibrated={}) == {}


if __name__ == "__main__":
    unittest.main()
