"""The Rust output-budget must match the Python hook on exit code, stdout and every state file."""

import json
import os
import sys
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import ON_WINDOWS, WINDOWS_ERROR_TEXT, ParityCase, run_pair, skip_without

BIG = "x" * 30000


def numbered_lines(count):
    return "".join(f"{index} abcdef\n" for index in range(count))


def mcp(response, tool="mcp__fake__fetch", **extra):
    return {"tool_name": tool, "tool_response": response, **extra}


def text_block(text):
    return {"type": "text", "text": text}


def old_spill_files(home):
    spill = home / ".claude" / "context-guard" / "spill"
    spill.mkdir(parents=True)
    stale = spill / "mcp-1-1-old.txt"
    fresh = spill / "mcp-2-2-fresh.txt"
    stale.write_text("old", encoding="utf-8", newline="\n")
    fresh.write_text("fresh", encoding="utf-8", newline="\n")
    (spill / "nested").mkdir()
    long_ago = time.time() - 5 * 24 * 3600
    os.utime(stale, (long_ago, long_ago))
    os.utime(spill / "nested", (long_ago, long_ago))


def spill_is_a_file(home):
    state = home / ".claude" / "context-guard"
    state.mkdir(parents=True)
    (state / "spill").write_text("not a directory", encoding="utf-8", newline="\n")


@skip_without("output-budget")
class TestOutputBudgetParity(ParityCase):
    def check(self, payload, env=None, setup=None):
        python, rust = run_pair("output-budget", "output-budget", payload, setup=setup, env=env)
        self.assert_parity(python, rust)
        return python

    def check_each(self, payloads, env=None):
        for payload in payloads:
            with self.subTest(payload=str(payload)[:80]):
                self.check(payload, env)

    def test_small_result_is_left_alone(self):
        python = self.check(mcp("x" * 1000))
        assert python.stdout is None

    def test_result_exactly_at_budget_is_left_alone_and_one_over_is_cut(self):
        self.check(mcp("x" * 20000))
        python = self.check(mcp("x" * 20001))
        assert "updatedToolOutput" in json.dumps(python.stdout)

    def test_big_text_result_is_cut_and_spilled(self):
        python = self.check(mcp(numbered_lines(5000)))
        assert python.state

    def test_text_blocks_are_joined_and_cut(self):
        self.check(mcp([text_block(numbered_lines(2000)), text_block(numbered_lines(2000))]))

    def test_content_dict_with_text_blocks_is_cut(self):
        self.check(mcp({"content": [text_block(numbered_lines(3000))], "isError": False}))

    def test_other_dict_result_is_serialised_then_cut(self):
        rows = [
            {"n": i, "name": f"é{i}", "ratio": i / 7, "ok": i % 2 == 0, "none": None}
            for i in range(900)
        ]
        self.check(
            mcp({"rows": rows, "next_cursor": "abc123", "big": 10**30, "tiny": 1e-7, "huge": 1e22})
        )

    def test_json_text_gets_the_not_valid_json_note(self):
        text = json.dumps(
            {"items": [{"n": i, "pad": "x" * 40} for i in range(800)], "next_cursor": "abc"}
        )
        self.check(mcp(text))

    def test_invalid_json_text_gets_no_note(self):
        self.check(mcp('{"items": [' + numbered_lines(3000)))

    def test_json_edge_texts_are_classified_alike(self):
        pad = " " * 21000
        texts = [
            "NaN" + pad,
            "[Infinity, -Infinity, NaN]" + pad,
            "﻿[1]" + pad,
            '"' + "a\\u00e9" * 8000 + '"',
            "[1,]" + pad,
            "-" + pad,
            "01" + pad,
            "1.5e+3" + pad,
            '{"a": 1, "a": 2}' + pad,
            "[]" + pad,
        ]
        self.check_each(mcp(text) for text in texts)

    def test_deeply_nested_json_text_fails_open_like_python(self):
        self.check(mcp("[" * 3000 + "]" * 3000))

    def test_result_with_an_image_block_is_left_alone(self):
        self.check(
            mcp([text_block(BIG), {"type": "image", "data": "AAAA", "mimeType": "image/png"}])
        )

    def test_non_text_shapes_are_left_alone(self):
        shapes = [
            5,
            1.5,
            True,
            None,
            [],
            [{"type": "text"}],
            [{"type": "text", "text": 5}],
            ["x" * 30000],
            {"content": "x" * 30000},
            {"content": [{"type": "resource"}]},
        ]
        self.check_each(mcp(shape) for shape in shapes)

    def test_missing_or_odd_tool_response_is_left_alone(self):
        self.check_each(
            [{"tool_name": "mcp__x__y"}, {"tool_name": "mcp__x__y", "tool_response": None}]
        )

    def test_non_mcp_tools_and_odd_tool_names_are_handled_alike(self):
        names = [
            "WebFetch",
            "Bash",
            "",
            None,
            0,
            False,
            5,
            1.5,
            True,
            [1],
            {"a": 1},
            "mcp_",
            "mcp__",
        ]
        self.check_each({"tool_name": name, "tool_response": BIG} for name in names)

    def test_missing_tool_name_is_left_alone(self):
        self.check({"tool_response": BIG})

    def test_subagent_gets_the_full_result_and_a_skip_log(self):
        self.check(mcp(BIG, agent_id="agent-1"))

    def test_agent_id_truthiness_matches_python(self):
        values = ["", 0, 0.0, False, None, [], {}, "a", 1, 2.5, True, [0], {"a": 1}]
        self.check_each(mcp(BIG, agent_id=value) for value in values)

    def test_exempt_prefix_is_never_cut(self):
        env = {"OUTPUT_BUDGET_EXEMPT": " mcp__fake__ , ,mcp__other__"}
        self.check(mcp(BIG), env)
        self.check(mcp(BIG, tool="mcp__other__x"), env)
        self.check(mcp(BIG, tool="mcp__third__x"), env)

    def test_exempt_list_of_only_separators_exempts_nothing(self):
        self.check(mcp(BIG), {"OUTPUT_BUDGET_EXEMPT": " , ,"})

    def test_subagent_wins_over_exempt(self):
        self.check(mcp(BIG, agent_id="a"), {"OUTPUT_BUDGET_EXEMPT": "mcp__"})

    def test_log_mode_records_but_does_not_cut(self):
        python = self.check(mcp(BIG), {"OUTPUT_BUDGET": "log"})
        rows = [
            row
            for row in python.state["log.jsonl"]
            if isinstance(row, dict) and row.get("event") == "mcp_would_trim"
        ]
        assert rows and rows[-1]["bytes_shown"] == 8000  # the default head 6000 plus tail 2000

    def test_mode_values_are_trimmed_and_case_folded(self):
        for value in [" LOG ", "Off", "TRIM", "bogus", "", "  "]:
            with self.subTest(value=value):
                self.check(mcp(BIG), {"OUTPUT_BUDGET": value})

    def test_off_switches_disable_it(self):
        self.check(mcp(BIG), {"OUTPUT_BUDGET": "off"})
        self.check(mcp(BIG), {"CONTEXT_GUARD": "off"})
        self.check(mcp(BIG), {"CONTEXT_GUARD": " OFF "})

    def test_off_does_not_read_bad_input(self):
        self.check("not json", {"OUTPUT_BUDGET": "off"})

    def test_context_guard_other_values_do_not_disable(self):
        self.check(mcp(BIG), {"CONTEXT_GUARD": "on"})

    def test_budget_and_head_come_from_env(self):
        self.check(mcp("y" * 3000), {"OUTPUT_BUDGET_BYTES": "2000", "OUTPUT_BUDGET_HEAD": "500"})

    def test_budget_larger_than_head_and_tail_reports_a_negative_cut(self):
        self.check(mcp("y" * 3000), {"OUTPUT_BUDGET_BYTES": "100"})

    def test_tail_can_be_turned_off(self):
        for value in ["0", " 0 "]:
            with self.subTest(value=value):
                self.check(mcp(numbered_lines(5000)), {"OUTPUT_BUDGET_TAIL": value})

    def test_tail_zero_spellings_that_are_not_zero_fall_back_to_default(self):
        for value in ["00", "-0", "+0", "0_0"]:
            with self.subTest(value=value):
                self.check(mcp(numbered_lines(5000)), {"OUTPUT_BUDGET_TAIL": value})

    def test_env_numbers_follow_python_int_rules(self):
        values = [
            "abc",
            "-5",
            "0",
            " 3000 ",
            "1_000",
            "+2500",
            "1__0",
            "_5",
            "5_",
            "1.5",
            "",
            "0x10",
        ]
        for value in values:
            with self.subTest(value=value):
                env = {
                    "OUTPUT_BUDGET_BYTES": "1000",
                    "OUTPUT_BUDGET_HEAD": value,
                    "OUTPUT_BUDGET_TAIL": value,
                }
                self.check(mcp(numbered_lines(3000)), env)
                self.check(mcp(numbered_lines(3000)), {"OUTPUT_BUDGET_BYTES": value})

    def test_head_and_tail_never_split_a_multibyte_character(self):
        for char in ["é", "世", "😀"]:
            for head in ["6000", "6001", "6002", "6003"]:
                with self.subTest(char=char, head=head):
                    env = {
                        "OUTPUT_BUDGET_HEAD": head,
                        "OUTPUT_BUDGET_TAIL": str(2000 + int(head) % 4),
                    }
                    self.check(mcp(char * 30000), env)

    def test_cut_prefers_a_line_break_in_the_right_half(self):
        text = ("a" * 4999 + "\n" + "b" * 3000 + "\n") * 6
        self.check(mcp(text), {"OUTPUT_BUDGET_HEAD": "6000", "OUTPUT_BUDGET_TAIL": "7000"})

    def test_cut_ignores_a_line_break_only_in_the_first_half(self):
        text = "a\n" + "b" * 30000 + "\nc" + "d" * 1990
        self.check(mcp(text))

    def test_mixed_multibyte_lines_are_cut_at_line_breaks(self):
        self.check(mcp("héllo wörld 世界 😀\n" * 3000))

    def test_tool_names_are_made_safe_for_the_spill_file(self):
        names = ["mcp__a b/c:d", "mcp__" + "n" * 100, "mcp__é世😀-ok_1", "mcp__" + "é" * 70]
        self.check_each(mcp(BIG, tool=name) for name in names)

    def test_old_spill_files_are_pruned_and_fresh_ones_kept(self):
        self.check(mcp(BIG), setup=old_spill_files)

    @unittest.skipIf(ON_WINDOWS, f"makedirs over a file: {WINDOWS_ERROR_TEXT}")
    def test_spill_path_that_is_a_file_fails_open_with_an_error_log(self):
        self.check(mcp(BIG), setup=spill_is_a_file)

    def test_bad_json_fails_open_with_the_same_error_text(self):
        bad = [
            "",
            "   ",
            "not json",
            "{",
            '{"a":',
            '{"a" 1}',
            '{"a":1,}',
            "[1,]",
            '{"a":1 "b":2}',
            "[1 2]",
            "[",
            '"abc',
            '"a\\x"',
            '"a\\u12"',
            '"a\\u12zz9"',
            '"\\ud800\\uzzzz"',
            '"tab\there"',
            "{} extra",
            "01",
            "-",
            "nul",
            "tru",
            "{'a': 1}",
            "﻿{}",
            "\n\n  oops",
            '{"a":\n\n  }',
            "{1: 2}",
            "[}",
            "{]",
            '{"a": 1}\n\n}',
            '"\\u00e9',
            "1e",
            "1.",
            '"x" "y"',
        ]
        self.check_each(bad)

    def test_valid_json_that_is_not_an_object_fails_open_with_a_type_error(self):
        self.check_each(["[]", '"text"', "5", "1.5", "true", "null", "NaN", "[1, 2]"])

    def test_carriage_returns_in_stdin_are_kept_as_they_are(self):
        self.check('{"tool_name": "mcp__x__y",\r\n "tool_response": "' + "x" * 30000 + '"}')
        self.check('{"a":\r\r}')

    def test_unicode_escapes_in_stdin_are_decoded(self):
        text = "\\u00e9\\ud83d\\ude00\\u4e16" * 6000
        self.check('{"tool_name": "mcp__x__y", "tool_response": "' + text + '"}')

    def test_lone_surrogate_escape_in_a_small_unused_field_is_ignored(self):
        self.check('{"tool_name": "WebFetch", "other": "\\ud800"}')

    def test_duplicate_keys_keep_the_last_value(self):
        raw = (
            '{"tool_name": "WebFetch", "tool_name": "mcp__a__b", "tool_response": "'
            + "x" * 30000
            + '"}'
        )
        self.check(raw)

    def test_dict_result_keeps_key_order_and_escapes(self):
        response = {
            "z": 1,
            "a": {"q": 'line\nbreak "quoted" \\ \t \u0001 \u007f é'},
            "m": [1.0, -0.0, 1e16, 1e15, 123456789.123456789, 5e-324],
        }
        self.check(mcp({**response, "pad": "p" * 30000}))
        self.check(
            '{"tool_name": "mcp__a__b", "tool_response": {"n": [1E3, 0.1e1, -1e-5, 12345678901234567890123, -0, 0.5]}}',
            {"OUTPUT_BUDGET_BYTES": "10"},
        )

    def test_nan_and_infinity_in_a_dict_result_print_like_python(self):
        raw = '{"tool_name": "mcp__a__b", "tool_response": {"v": [NaN, Infinity, -Infinity]}}'
        self.check(raw, {"OUTPUT_BUDGET_BYTES": "10"})

    def test_extra_payload_fields_are_ignored(self):
        self.check(mcp(BIG, session_id="s1", hook_event_name="PostToolUse", tool_input={"q": 1}))

    def test_existing_log_lines_are_appended_to(self):
        def seed(home):
            state = home / ".claude" / "context-guard"
            state.mkdir(parents=True)
            (state / "log.jsonl").write_text(
                '{"hook": "other", "event": "x"}\n', encoding="utf-8", newline="\n"
            )

        self.check(mcp(BIG), setup=seed)

    def test_lone_surrogates_read_as_replacement_characters(self):
        noisy = "".join(f"{index} abc \ud800 Error: x\n" for index in range(2500))
        self.check_each([mcp(noisy), mcp("short \ud800"), mcp([text_block("x\udbff" * 9000)])])


if __name__ == "__main__":
    unittest.main()
