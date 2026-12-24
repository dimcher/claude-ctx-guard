"""The Rust bash-budget must match the Python hook on exit code, stdout and every state file."""

import json
import os
import sys
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import (
    ON_WINDOWS,
    STATE_REL,
    WINDOWS_ERROR_TEXT,
    WINDOWS_RECURSION,
    ParityCase,
    run_pair,
    skip_without,
)


def numbered_lines(count):
    return "".join(f"{index} abcdef\n" for index in range(count))


def bash(stdout="", stderr="", **extra):
    return {"tool_name": "Bash", "tool_response": {"stdout": stdout, "stderr": stderr, **extra}}


def long_text(prefix_lines=400, middle="", suffix_lines=400):
    return numbered_lines(prefix_lines) + middle + numbered_lines(suffix_lines)


def note_rows(python, stream="stdout"):
    text = python.stdout["hookSpecificOutput"]["updatedToolOutput"][stream]
    after_header = text.split("lines after it:]\n", 1)[1]
    return after_header.split("\n\n", 1)[0].split("\n")


def noisy_middle(count):
    return "".join(f"line {index} Error: thing {index} failed\n" for index in range(count))


def old_spill_files(home):
    spill = home / STATE_REL / "spill"
    spill.mkdir(parents=True)
    stale = spill / "bash-1-1.txt"
    fresh = spill / "bash-2-2.txt"
    stale.write_text("old", encoding="utf-8", newline="\n")
    fresh.write_text("fresh", encoding="utf-8", newline="\n")
    (spill / "nested").mkdir()
    long_ago = time.time() - 5 * 24 * 3600
    os.utime(stale, (long_ago, long_ago))
    os.utime(spill / "nested", (long_ago, long_ago))


def spill_is_a_file(home):
    state = home / STATE_REL
    state.mkdir(parents=True)
    (state / "spill").write_text("not a directory", encoding="utf-8", newline="\n")


def with_transcript(body, version="2.1.339", name="transcript.jsonl"):
    def build(home):
        path = home / name
        path.write_text(
            json.dumps({"type": "user", "version": version, "message": {"content": "hi"}}) + "\n",
            encoding="utf-8",
            newline="\n",
        )
        return {"tool_use_id": "toolu_1", **body, "transcript_path": str(path)}

    return build


def lone_surrogate_payload():
    body = json.dumps(bash(stdout=long_text(middle="x\ud83dy\n" * 700)))
    assert "\\ud83d" in body
    return body


@skip_without("bash-budget")
class TestBashBudgetParity(ParityCase):
    def check(self, payload, env=None, setup=None, args=()):
        python, rust = run_pair(
            "bash-budget", "bash-budget", payload, setup=setup, env=env, args=args
        )
        self.assert_parity(python, rust)
        return python

    def check_each(self, payloads, env=None):
        for payload in payloads:
            with self.subTest(payload=str(payload)[:80]):
                self.check(payload, env)

    def check_cut(self, payload, **kwargs):
        python = self.check(payload, **kwargs)
        self.assert_trimmed(python)
        return python

    def assert_trimmed(self, python):
        assert "updatedToolOutput" in json.dumps(python.stdout)

    def test_small_output_is_left_alone(self):
        python = self.check(bash("hello\n"))
        assert python.stdout is None

    def test_log_mode_records_would_trim_without_spilling(self):
        python = self.check(bash(numbered_lines(2500)), env={"BASH_BUDGET": "log"})
        assert python.stdout is None
        assert not [key for key in python.state if key.startswith("spill/")], (
            "log mode should not write a spill file"
        )
        rows = [
            row
            for row in python.state["log.jsonl"]
            if isinstance(row, dict) and row.get("event") == "bash_would_trim"
        ]
        assert rows and 0 < rows[-1]["bytes_kept"] < rows[-1]["bytes"]

    def test_log_mode_at_the_harness_limit_records_the_skip(self):
        python = self.check(
            bash(numbered_lines(2500)),
            env={"BASH_BUDGET": "log", "BASH_MAX_OUTPUT_LENGTH": "100"},
        )
        rows = [
            row
            for row in python.state["log.jsonl"]
            if isinstance(row, dict) and row.get("event") == "bash_skip_persisted"
        ]
        assert rows

    def test_output_exactly_at_budget_is_left_alone_and_one_over_is_cut(self):
        self.check(bash("x" * 8000))
        self.assert_trimmed(self.check(bash("x" * 8001)))

    def test_two_streams_over_budget_together_share_one_view(self):
        python = self.check_cut(bash("a" * 4500, "b" * 4500))
        updated = python.stdout["hookSpecificOutput"]["updatedToolOutput"]
        assert updated["stdout"].startswith("a" * 1500 + "\n[bash-budget:")
        assert updated["stderr"].startswith("b" * 1500 + "\n[bash-budget:")

    def test_a_short_stream_beside_a_long_one_is_kept_whole(self):
        python = self.check_cut(bash("a" * 9000, "b" * 300))
        assert python.stdout["hookSpecificOutput"]["updatedToolOutput"]["stderr"] == "b" * 300
        self.check(bash("a" * 4000, "b" * 3900))

    def test_stdout_over_budget_is_cut_and_spilled(self):
        python = self.check(bash(numbered_lines(2500)))
        self.assert_trimmed(python)
        assert python.state

    def test_stderr_over_budget_is_cut_and_spilled(self):
        self.assert_trimmed(self.check(bash("", numbered_lines(2500))))

    def test_both_streams_are_cut_and_both_spilled(self):
        self.assert_trimmed(self.check(bash(numbered_lines(600), numbered_lines(700))))

    def test_one_long_stream_with_one_short_stream(self):
        self.assert_trimmed(self.check(bash(numbered_lines(2500), "short stderr\n")))

    def test_output_at_the_harness_limit_is_skipped_and_logged(self):
        python = self.check(bash("x" * 30000))
        assert python.stdout is None
        self.check(bash("x" * 29999, "", interrupted=False))

    def test_harness_limit_comes_from_env(self):
        self.check(bash(numbered_lines(2500)), env={"BASH_MAX_OUTPUT_LENGTH": "10000"})
        self.check(bash(numbered_lines(2500)), env={"BASH_MAX_OUTPUT_LENGTH": "100000"})

    def test_harness_limit_accepts_python_int_spellings(self):
        for value in (" 12_000 ", "+50000", "0", "-5", "99999999999999999999999"):
            with self.subTest(value=value):
                self.check(bash(numbered_lines(2500)), env={"BASH_MAX_OUTPUT_LENGTH": value})

    def test_empty_harness_limit_means_default(self):
        self.check(bash(numbered_lines(2500)), env={"BASH_MAX_OUTPUT_LENGTH": ""})

    def test_bad_harness_limit_means_the_default(self):
        for value in ("abc", " ", "1__0", "_1", "1.5", "0x10"):
            with self.subTest(value=value):
                python = self.check(
                    bash(numbered_lines(2500)), env={"BASH_MAX_OUTPUT_LENGTH": value}
                )
                assert python.returncode == 0
                self.assert_trimmed(python)

    def test_bad_harness_limit_does_not_stop_an_off_hook(self):
        python = self.check(bash("x"), env={"BASH_MAX_OUTPUT_LENGTH": "abc", "BASH_BUDGET": "off"})
        assert python.returncode == 0

    def test_error_lines_in_the_hidden_middle_are_listed(self):
        python = self.check(
            bash(long_text(400, "Traceback (most recent call last):\n  panic: not found\n", 400))
        )
        assert "error-looking" in json.dumps(python.stdout)

    def test_only_the_first_twenty_error_lines_are_listed(self):
        self.check_cut(bash(long_text(400, noisy_middle(60), 400)))

    def test_error_lines_are_stripped_and_capped_at_300_characters(self):
        middle = "   \t  ERROR " + "z" * 400 + "   \n" + "   fatal é" + "ü" * 400 + "\n"
        self.check_cut(bash(long_text(400, middle, 400)))

    def test_error_words_match_on_word_boundaries_and_ignore_case(self):
        middle = "terror\nFAILED\nerrors found\nno Warning here\nundenied\nDENIED access\nnot  found\nNot Found\nfailures\n"
        self.check_cut(bash(long_text(400, middle, 400)))

    def test_lean_error_keeps_the_two_lines_after_it(self):
        middle = (
            "error: ./././Foo.lean:3:8: type mismatch\n  rfl\nhas type\n  ?a = ?a : Prop\n"
            "warning: ./././Bar.lean:9:0: declaration uses 'sorry'\n\nnext\n"
        )
        python = self.check_cut(bash(long_text(400, middle, 400)))
        shown = json.dumps(python.stdout)
        kept = "- error: ./././Foo.lean:3:8: type mismatch\\n  rfl\\n  has type\\n- warning"
        assert kept in shown
        assert "?a = ?a" not in shown

    def test_lines_after_hits_stop_at_a_blank_line_and_at_ten_in_all(self):
        middle = "".join(f"fatal {index}\n  more {index}\n\n  gone {index}\n" for index in range(3))
        middle += "".join(f"error {index}\nafter {index}a\nafter {index}b\n" for index in range(8))
        python = self.check_cut(bash(long_text(400, middle, 400)))
        expected = []
        for index in range(3):
            expected += [f"- fatal {index}", f"  more {index}"]
        for index in range(3):
            expected += [f"- error {index}", f"  after {index}a", f"  after {index}b"]
        expected += ["- error 3", "  after 3a"] + [f"- error {index}" for index in range(4, 8)]
        assert note_rows(python) == expected

    def test_lines_after_a_hit_are_stripped_and_capped_at_200_characters(self):
        middle = "error here\n   \t" + "q" * 300 + "  \n" + "é" * 250 + "\n"
        python = self.check_cut(bash(long_text(400, middle, 400)))
        assert note_rows(python) == ["- error here", "  " + "q" * 200, "  " + "é" * 200]

    def test_windows_line_endings_end_the_lines_after_a_hit_at_a_blank_line(self):
        middle = "error a\r\n  ctx1\r\n\r\n  gone\r\nerror b\r\nx\r\n"
        python = self.check_cut(bash(long_text(400, middle, 400)))
        assert note_rows(python) == ["- error a", "  ctx1", "- error b", "  x", "  0 abcdef"]

    def test_a_hit_right_after_a_hit_is_listed_as_a_hit(self):
        middle = "error one\nfatal two\nafter two\n"
        python = self.check_cut(bash(long_text(400, middle, 400)))
        assert note_rows(python) == ["- error one", "- fatal two", "  after two", "  0 abcdef"]

    def test_the_twenty_first_hit_ends_the_list_after_the_twentieth_keeps_its_lines(self):
        middle = "".join(f"error {index}\n" for index in range(20))
        middle += "after twentieth\nerror 20\nafter twenty-first\n"
        python = self.check_cut(bash(long_text(400, middle, 400)))
        assert note_rows(python) == [f"- error {index}" for index in range(20)] + [
            "  after twentieth"
        ]

    def test_error_in_the_visible_head_or_tail_is_not_repeated(self):
        self.check_cut(bash("error at top\n" + numbered_lines(1500) + "fatal at end\n"))

    def test_no_error_lines_means_no_error_note(self):
        python = self.check(bash(numbered_lines(2500)))
        assert "error-looking" not in json.dumps(python.stdout)

    def test_text_without_any_newline_is_cut_at_fixed_sizes(self):
        self.check_cut(bash("x" * 9000))

    def test_newline_positions_around_the_head_cut(self):
        for at in (1498, 1499, 1500, 1501, 2998, 2999, 3000, 3001):
            with self.subTest(at=at):
                text = "x" * at + "\n" + "y" * (9000 - at)
                self.check_cut(bash(text))

    def test_newline_positions_around_the_tail_cut(self):
        total = 9000
        for offset in (1998, 1999, 2000, 2001, 2998, 2999, 3000):
            with self.subTest(offset=offset):
                text = "x" * (total - offset) + "\n" + "y" * (offset - 1)
                self.check_cut(bash(text))

    def test_multibyte_text_is_counted_and_cut_by_characters(self):
        text = "é" * 1400 + "\n" + "日本語" * 1500 + "\n" + "😀" * 2500 + "\nend ü\n"
        self.check_cut(bash(text))

    def test_multibyte_text_with_newlines_near_both_cuts(self):
        head = "é" * 2000 + "\n" + "日" * 998 + "\n"
        middle = "😀 error here\n" + "ü" * 3000 + "\n"
        tail = "ö" * 500 + "\n" + "文" * 1700 + "\n"
        self.check_cut(bash(head + middle + tail))

    def test_four_byte_characters_straddling_the_cuts(self):
        self.check_cut(bash("😀" * 3001 + "\n" + "𝄞" * 3000 + "\n" + "😀" * 2001))

    def test_output_is_ascii_escaped_json(self):
        python = self.check(bash("café ☕ 😀\n" * 1200))
        self.assert_trimmed(python)

    def test_other_response_fields_pass_through_untouched(self):
        body = bash(
            numbered_lines(2500),
            "",
            interrupted=False,
            isImage=False,
            backgroundTaskId="b1",
            returnCodeInterpretation=None,
            nested={"a": [1, 2.5, None, "é", 10**30]},
            count=3,
            ratio=1e22,
        )
        self.check_cut(body)

    def test_interrupted_and_background_flags_do_not_change_the_cut(self):
        self.check_cut(bash(numbered_lines(2500), interrupted=True, backgroundTaskId="task-9"))

    def test_missing_streams_are_not_added_back(self):
        self.check_cut({"tool_name": "Bash", "tool_response": {"stdout": numbered_lines(2500)}})
        self.check_cut({"tool_name": "Bash", "tool_response": {"stderr": numbered_lines(2500)}})
        self.check({"tool_name": "Bash", "tool_response": {"interrupted": True}})

    def test_non_string_streams_count_as_empty(self):
        self.check_each(
            [
                {
                    "tool_name": "Bash",
                    "tool_response": {"stdout": None, "stderr": numbered_lines(2500)},
                },
                {"tool_name": "Bash", "tool_response": {"stdout": ["x" * 9000], "stderr": 5}},
                {
                    "tool_name": "Bash",
                    "tool_response": {"stdout": numbered_lines(2500), "stderr": {"a": 1}},
                },
            ]
        )

    def test_duplicate_keys_keep_the_last_value(self):
        raw = (
            '{"tool_name": "Bash", "tool_response": {"stdout": "a", "stderr": "b", "stdout": "'
            + "x\\n" * 5000
            + '"}}'
        )
        self.check_cut(raw)

    def test_other_tools_are_left_alone(self):
        self.check_each(
            [
                {"tool_name": "Read", "tool_response": {"stdout": numbered_lines(2500)}},
                {"tool_name": "bash", "tool_response": {"stdout": numbered_lines(2500)}},
                {"tool_name": None, "tool_response": {"stdout": numbered_lines(2500)}},
                {"tool_response": {"stdout": numbered_lines(2500)}},
            ]
        )

    def test_non_dict_responses_are_left_alone(self):
        self.check_each(
            [
                {"tool_name": "Bash", "tool_response": numbered_lines(2500)},
                {"tool_name": "Bash", "tool_response": [numbered_lines(2500)]},
                {"tool_name": "Bash", "tool_response": None},
                {"tool_name": "Bash"},
            ]
        )

    def test_bad_input_fails_open_and_logs_the_error(self):
        self.check_each(
            [
                "not json",
                "",
                "{",
                '{"tool_name": "Bash",}',
                "[1, 2",
                '{"a": 1} trailing',
                "﻿{}",
                '{"a": "bad \\x escape"}',
                "NaN",
                "[" * 1100 + "]" * 1100,
            ]
        )

    @unittest.skipIf(ON_WINDOWS, WINDOWS_RECURSION)
    def test_nesting_at_the_python_parse_limit_fails_open(self):
        self.check_each(["[" * 9998 + "]" * 9998, "[" * 9999 + "]" * 9999])

    def test_valid_json_that_is_not_an_object_logs_an_error(self):
        self.check_each(["[]", "[1]", '"text"', "5", "1.5", "true", "null"])

    def test_error_text_is_cut_at_200_characters(self):
        self.check("{" + "é" * 500)

    def test_nan_and_infinity_pass_through_like_python(self):
        raw = (
            '{"tool_name": "Bash", "tool_response": {"stdout": "'
            + "x\\n" * 5000
            + '", "n": NaN, "i": -Infinity}}'
        )
        self.check_cut(raw)

    def test_off_mode_does_nothing(self):
        for env in (
            {"BASH_BUDGET": "off"},
            {"CONTEXT_GUARD": "off"},
            {"CONTEXT_GUARD": " OFF "},
            {"BASH_BUDGET": " Off "},
        ):
            with self.subTest(env=env):
                python = self.check(bash(numbered_lines(2500)), env=env)
                assert python.state == {}

    def test_log_mode_records_the_response_shape_only(self):
        python = self.check(
            bash(numbered_lines(2500), interrupted=False, n=3, f=1.5, l=[1], d={}, z=None),
            env={"BASH_BUDGET": "log"},
        )
        assert python.stdout is None
        assert python.state

    def test_log_flag_acts_like_log_mode(self):
        self.check(bash(numbered_lines(2500)), args=["--log"])

    def test_log_mode_logs_small_output_and_odd_responses_too(self):
        env = {"BASH_BUDGET": "log"}
        self.check_each(
            [bash("hi"), {"tool_name": "Bash", "tool_response": {}}, {"tool_name": "Read"}]
        )
        self.check(bash("é" * 10), env=env)

    def test_unknown_mode_falls_back_to_trim(self):
        for value in ("", "nonsense", " TRIM "):
            with self.subTest(value=value):
                self.assert_trimmed(
                    self.check(bash(numbered_lines(2500)), env={"BASH_BUDGET": value})
                )

    def test_old_spill_files_are_pruned_and_fresh_ones_kept(self):
        self.check(bash(numbered_lines(2500)), setup=old_spill_files)

    @unittest.skipIf(ON_WINDOWS, f"makedirs over a file: {WINDOWS_ERROR_TEXT}")
    def test_spill_dir_that_is_a_file_logs_the_error(self):
        python = self.check(bash(numbered_lines(2500)), setup=spill_is_a_file)
        assert python.stdout is None

    def test_trim_is_recorded_for_the_self_check(self):
        python = self.check(with_transcript(bash(numbered_lines(2500))))
        assert "trim-check.json" in json.dumps(sorted(python.state))

    def test_trim_of_the_larger_stderr_is_recorded_from_stderr(self):
        self.check_cut(with_transcript(bash(numbered_lines(300), numbered_lines(1500))))

    def test_trim_with_equal_streams_records_stdout(self):
        self.check_cut(with_transcript(bash(numbered_lines(700), numbered_lines(700))))

    def test_trim_is_recorded_with_a_probe_from_the_hidden_middle(self):
        self.check_cut(with_transcript(bash(long_text(400, noisy_middle(30), 400))))

    def test_transcript_without_a_version_records_nothing(self):
        def build(home):
            path = home / "plain.jsonl"
            path.write_text('{"type": "user"}\n', encoding="utf-8", newline="\n")
            return {**bash(numbered_lines(2500)), "transcript_path": str(path)}

        self.check(build)

    def test_missing_empty_or_odd_transcript_paths_record_nothing(self):
        for value in ("/nonexistent/transcript.jsonl", "", None, 5, ["x"], {"a": 1}):
            with self.subTest(value=value):
                self.check({**bash(numbered_lines(2500)), "transcript_path": value})
        self.check(bash(numbered_lines(2500)))

    def test_several_trims_in_a_row_keep_one_pending_list(self):
        def build(home):
            return with_transcript(bash(numbered_lines(2500)))(home)

        self.check(build, setup=lambda home: self.seed_pending(home))

    def seed_pending(self, home):
        state = home / STATE_REL
        state.mkdir(parents=True)
        pending = [
            {
                "transcript": f"/t{index}",
                "spill": f"s{index}.txt",
                "probe": "p",
                "version": "2.1.1",
                "ts": 1.0,
            }
            for index in range(25)
        ]
        (state / "trim-check.json").write_text(
            json.dumps({"pending": pending, "verdicts": {}}), encoding="utf-8", newline="\n"
        )

    def test_lone_surrogates_read_as_replacement_characters(self):
        noisy = "".join(f"{index} abc \ud800 Error: x\n" for index in range(2500))
        self.check_each([bash(noisy, "\udc00"), bash("short \ud800"), lone_surrogate_payload()])


if __name__ == "__main__":
    unittest.main()
