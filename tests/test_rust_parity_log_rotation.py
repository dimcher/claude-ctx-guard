"""The Rust and Python hooks must cut an oversized log file to the same bytes."""

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
sys.path.insert(0, str(Path(__file__).parent.parent / "hooks"))

import ctx_guard_log
from rust_parity import STATE_REL, ParityCase, run_pair, skip_on_windows, skip_without

BIG = "x" * 30000
LINE_COUNT = ctx_guard_log.MAX_LOG_BYTES // 40


def seed_lines(count, trailing=""):
    rows = (json.dumps({"n": index, "pad": "p" * (index % 40)}) for index in range(count))
    return "".join(f"{row}\n" for row in rows) + trailing


def seed_file(name, text):
    def setup(home):
        state = home / STATE_REL
        state.mkdir(parents=True, exist_ok=True)
        (state / name).write_text(text, encoding="utf-8", newline="\n")

    return setup


def raw_lines(side, name):
    return (side.home / STATE_REL / name).read_bytes().split(b"\n")


def is_new_line(raw):
    return b'"ts"' in raw


class RotationParity(ParityCase):
    def assert_same_cut(self, python, rust, name):
        python_lines, rust_lines = raw_lines(python, name), raw_lines(rust, name)
        assert rust_lines[:-2] == python_lines[:-2]
        assert is_new_line(python_lines[-2])
        assert is_new_line(rust_lines[-2])
        assert python_lines[-1] == b""
        assert rust_lines[-1] == b""
        size = sum(len(line) + 1 for line in python_lines)
        assert size <= ctx_guard_log.KEEP_LOG_BYTES + 400
        assert size > ctx_guard_log.KEEP_LOG_BYTES - 400


@skip_without("output-budget")
class TestLogJsonlRotationParity(RotationParity):
    def run_with(self, text):
        payload = {"tool_name": "mcp__fake__fetch", "tool_response": BIG}
        return run_pair(
            "output-budget", "output-budget", payload, setup=seed_file("log.jsonl", text)
        )

    def test_an_oversized_log_is_cut_to_the_same_bytes(self):
        python, rust = self.run_with(seed_lines(LINE_COUNT))
        self.assert_same_cut(python, rust, "log.jsonl")

    def test_a_partial_last_line_is_cut_the_same_way(self):
        python, rust = self.run_with(seed_lines(LINE_COUNT, trailing='{"half": '))
        self.assert_same_cut(python, rust, "log.jsonl")
        assert b"half" not in (python.home / STATE_REL / "log.jsonl").read_bytes()

    def test_a_log_under_the_limit_is_kept_whole(self):
        python, rust = self.run_with(seed_lines(50))
        assert raw_lines(rust, "log.jsonl")[:50] == raw_lines(python, "log.jsonl")[:50]
        assert len(raw_lines(python, "log.jsonl")) == len(raw_lines(rust, "log.jsonl"))


@skip_without("idle-compact")
@skip_on_windows("idle-compact is not built for Windows")
class TestOutcomesRotationParity(RotationParity):
    def test_an_oversized_outcomes_file_is_cut_to_the_same_bytes(self):
        def setup(home):
            seed_file("session-outcomes.jsonl", seed_lines(LINE_COUNT))(home)
            (home / "t.jsonl").write_text(
                json.dumps(
                    {
                        "type": "assistant",
                        "message": {
                            "usage": {
                                "input_tokens": 100,
                                "cache_creation_input_tokens": 0,
                                "cache_read_input_tokens": 0,
                            }
                        },
                    }
                )
                + "\n",
                encoding="utf-8",
                newline="\n",
            )

        def payload(home):
            return {
                "notification_type": "idle_prompt",
                "session_id": "s1",
                "cwd": "/work",
                "transcript_path": str(home / "t.jsonl"),
            }

        python, rust = run_pair(
            "idle-compact",
            "idle-compact",
            payload,
            setup=setup,
            env={"IDLE_COMPACT_AUTO_CALIBRATE": "off"},
        )
        self.assert_same_cut(python, rust, "session-outcomes.jsonl")


if __name__ == "__main__":
    unittest.main()
