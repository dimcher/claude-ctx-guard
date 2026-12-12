"""The Rust context-guard must match the Python hook on exit code, stdout and every state file."""

import json
import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import ParityCase, run_pair, skip_without

PYTHON_FILTER_LAUNCH = re.compile(r"(?<=>\()\S*python\S* -I ")


def same_filter_launch(output):
    """Python starts the output filter as `python -I filter`, Rust runs the filter path itself."""
    return json.loads(PYTHON_FILTER_LAUNCH.sub("", json.dumps(output)))


def bash(command="npm test", event="PreToolUse", **extra):
    payload = {"tool_name": "Bash", "tool_input": {"command": command, **extra}}
    if event:
        payload["hook_event_name"] = event
    return payload


def big_read(**tool_input):
    def build(home):
        path = home / "big.txt"
        path.write_text("".join(f"{index} some text here\n" for index in range(6000)))
        return {
            "hook_event_name": "PreToolUse",
            "tool_name": "Read",
            "tool_input": {"file_path": str(path), **tool_input},
        }

    return build


@skip_without("context-guard")
class TestContextGuardParity(ParityCase):
    def check(self, payload, **extra):
        python, rust = run_pair("context-guard", "context-guard", payload)
        python.stdout = same_filter_launch(python.stdout)
        self.assert_parity(python, rust)
        return python

    def check_each(self, payloads):
        for payload in payloads:
            with self.subTest(payload=str(payload)[:100]):
                self.check(payload)

    def test_a_plain_command_is_wrapped(self):
        assert self.check(bash()).stdout is not None

    def test_run_in_background_uses_python_truthiness(self):
        self.check_each(
            [
                bash(run_in_background=value)
                for value in (True, False, 0, 1, "", "yes", [], [0], {}, {"x": 1}, None)
            ]
        )

    def test_agent_id_uses_python_truthiness(self):
        self.check_each(
            [
                {**bash(), "agent_id": value}
                for value in ("", "agent-1", 0, False, None, [], {"x": 1})
            ]
        )

    def test_a_subagent_bash_call_is_not_wrapped(self):
        python, rust = run_pair("context-guard", "context-guard", {**bash(), "agent_id": "agent-1"})
        self.assert_parity(python, rust)
        for result in (python, rust):
            assert "updatedInput" not in json.dumps(result.stdout)

    def test_a_main_thread_bash_call_is_wrapped(self):
        assert "updatedInput" in json.dumps(self.check(bash()).stdout)

    def test_a_missing_event_name_still_guards_the_tool(self):
        assert self.check(bash(event=None)).stdout is not None

    def test_a_lone_surrogate_in_the_command_reads_as_a_replacement_character(self):
        assert "�" in json.dumps(self.check(bash("ls �")).stdout, ensure_ascii=False)

    def test_a_big_read_is_capped(self):
        assert self.check(big_read()).stdout is not None

    def test_paging_fields_use_python_truthiness(self):
        cases = [
            big_read(**{key: value})
            for key in ("limit", "offset", "pages")
            for value in (0, None, "", 5, "1-2")
        ]
        for payload in cases:
            with self.subTest():
                self.check(payload)


@skip_without("context-guard")
class TestContextGuardKnownDifferences(unittest.TestCase):
    """Cases where the binary is meant to differ from Python, pinned so a change is noticed."""

    def test_a_nan_agent_id_counts_as_unset_in_rust_but_set_in_python(self):
        payload = big_read()
        python, rust = run_pair(
            "context-guard",
            "context-guard",
            lambda home: json.dumps({**payload(home), "agent_id": float("nan")}),
        )
        assert python.stdout is None
        assert rust.stdout is not None


if __name__ == "__main__":
    unittest.main()
