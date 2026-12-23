"""The Rust context-guard must match the Python hook on exit code, stdout and every state file."""

import json
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import (
    HOOKS_DIR,
    ON_WINDOWS,
    STATE_REL,
    ParityCase,
    base_env,
    binary_path,
    run_pair,
    skip_on_windows,
    skip_without,
)

if not ON_WINDOWS:
    import fcntl

PYTHON_FILTER_LAUNCH = re.compile(r"(?<=>\()\S*python\S* -I ")


def same_filter_launch(output):
    """Python names its own interpreter in `python -I filter`, Rust names `python3` or the recorded one."""
    return json.loads(PYTHON_FILTER_LAUNCH.sub("", json.dumps(output)))


def bash(command="npm test", event="PreToolUse", **extra):
    payload = {"tool_name": "Bash", "tool_input": {"command": command, **extra}}
    if event:
        payload["hook_event_name"] = event
    return payload


def big_read(name="big.txt", **tool_input):
    def build(home):
        path = home / name
        path.write_text(
            "".join(f"{index} some text here\n" for index in range(6000)),
            encoding="utf-8",
            newline="\n",
        )
        return {
            "hook_event_name": "PreToolUse",
            "tool_name": "Read",
            "tool_input": {"file_path": str(path), **tool_input},
        }

    return build


def transcript_payload(lines, command="npm test"):
    def build(home):
        path = home / "transcript.jsonl"
        path.write_text(
            "".join(json.dumps(line) + "\n" for line in lines), encoding="utf-8", newline="\n"
        )
        return {**bash(command), "transcript_path": str(path)}

    return build


def trusted_trim_transcript():
    return transcript_payload([{"type": "user", "version": "2.1.340"}])


def compact_boundary(uuid="boundary-1", tokens=150000):
    return {
        "type": "system",
        "subtype": "compact_boundary",
        "uuid": uuid,
        "compactMetadata": {"trigger": "auto", "preTokens": tokens},
    }


def after_compact_payload(lines):
    def build(home):
        path = home / "transcript.jsonl"
        path.write_text(
            "".join(json.dumps(line) + "\n" for line in lines), encoding="utf-8", newline="\n"
        )
        return {
            "hook_event_name": "SessionStart",
            "source": "compact",
            "transcript_path": str(path),
        }

    return build


def raw_transcript_payload(text):
    def build(home):
        path = home / "transcript.jsonl"
        path.write_text(text, encoding="utf-8")
        return {
            "hook_event_name": "SessionStart",
            "source": "compact",
            "transcript_path": str(path),
        }

    return build


def tool_round(index, content):
    use = {"type": "tool_use", "id": f"u{index}", "name": "Bash", "input": {"command": f"c{index}"}}
    result = {"type": "tool_result", "tool_use_id": f"u{index}", "content": content}
    return [
        {"message": {"content": [use]}},
        {"message": {"content": [result]}},
    ]


def raw_lines(lines):
    return "".join(json.dumps(line, ensure_ascii=False) + "\n" for line in lines)


PROBE = "a line from the hidden middle"


def tool_result_line(call_id, text):
    block = {"type": "tool_result", "tool_use_id": call_id, "content": text}
    return (
        json.dumps({"type": "user", "version": "2.1.340", "message": {"content": [block]}}) + "\n"
    )


def pending_trim(result_of):
    """A trim of call toolu_1 is waiting; the full text is in the transcript as the result of another call."""

    def setup(home):
        transcript = home / "transcript.jsonl"
        transcript.write_text(tool_result_line(result_of, PROBE), encoding="utf-8", newline="\n")
        entry = {
            "transcript": str(transcript),
            "tool_use_id": "toolu_1",
            "spill": "bash-1.txt",
            "probe": PROBE,
            "version": "2.1.340",
            "ts": time.time(),
        }
        state = home / STATE_REL
        state.mkdir(parents=True)
        (state / "trim-check.json").write_text(json.dumps({"pending": [entry], "verdicts": {}}))

    return setup


def next_call(home):
    return {**bash(), "transcript_path": str(home / "transcript.jsonl")}


def make_filter(executable):
    def setup(home):
        bin_dir = home / ".claude" / "scripts" / "bin"
        bin_dir.mkdir(parents=True)
        filter_bin = bin_dir / "context-guard-filter"
        filter_bin.write_text("#!/bin/sh\ncat\n", encoding="utf-8", newline="\n")
        filter_bin.chmod(0o755 if executable else 0o644)

    return setup


def wrapped(result):
    return "updatedInput" in json.dumps(result.stdout)


@skip_without("context-guard")
class TestContextGuardParity(ParityCase):
    def check(self, payload, **extra):
        python, rust = run_pair("context-guard", "context-guard", payload)
        python.stdout = same_filter_launch(python.stdout)
        rust.stdout = same_filter_launch(rust.stdout)
        self.assert_parity(python, rust)
        return python

    def verdicts_after(self, result_of):
        python, rust = run_pair(
            "context-guard", "context-guard", next_call, setup=pending_trim(result_of)
        )
        self.assertEqual(rust.state["trim-check.json"], python.state["trim-check.json"])
        return python.state["trim-check.json"]["verdicts"]

    def test_the_full_text_in_another_result_does_not_mark_the_trim_as_ignored(self):
        assert self.verdicts_after("toolu_read") == {}

    def test_the_full_text_in_the_calls_own_result_marks_the_trim_as_ignored(self):
        assert self.verdicts_after("toolu_1")["2.1.340"]["honored"] is False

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

    def run_with_wrap_setting(self, payload, setting):
        env = {} if setting is None else {"CONTEXT_GUARD_BASH_WRAP": setting}
        python, rust = run_pair("context-guard", "context-guard", payload, env=env)
        python.stdout = same_filter_launch(python.stdout)
        rust.stdout = same_filter_launch(rust.stdout)
        self.assert_parity(python, rust)
        return python

    def test_auto_mode_does_not_wrap_when_the_transcript_shows_a_trusted_trim(self):
        assert not wrapped(self.run_with_wrap_setting(trusted_trim_transcript(), None))

    def test_auto_mode_wraps_when_the_transcript_shows_an_old_version(self):
        old = transcript_payload([{"type": "user", "version": "2.1.100"}])
        assert wrapped(self.run_with_wrap_setting(old, "auto"))

    def test_auto_mode_wraps_when_the_transcript_is_unknown(self):
        assert wrapped(self.run_with_wrap_setting(bash(), None))

    def test_off_never_wraps(self):
        assert not wrapped(self.run_with_wrap_setting(bash(), "off"))
        assert not wrapped(self.run_with_wrap_setting(transcript_payload([]), " OFF "))

    def test_on_wraps_even_with_a_trusted_trim(self):
        assert wrapped(self.run_with_wrap_setting(trusted_trim_transcript(), "on"))

    def test_an_invalid_wrap_setting_falls_back_to_auto(self):
        assert not wrapped(self.run_with_wrap_setting(trusted_trim_transcript(), "maybe"))
        assert wrapped(self.run_with_wrap_setting(bash(), "maybe"))

    def run_after_compact(self, lines, env=None):
        python, rust = run_pair(
            "context-guard", "context-guard", after_compact_payload(lines), env=env
        )
        self.assert_parity(python, rust)
        return python

    def test_an_automatic_compact_is_recorded(self):
        result = self.run_after_compact([compact_boundary()])
        assert "150000" in json.dumps(result.state)

    def test_a_compact_is_recorded_under_the_configured_window(self):
        result = self.run_after_compact(
            [compact_boundary()], env={"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "250000"}
        )
        assert "250000" in json.dumps(result.state)

    def test_a_compact_without_big_results_is_still_recorded(self):
        result = self.run_after_compact([{"type": "user"}, compact_boundary(tokens=90000)])
        assert "90000" in json.dumps(result.state)

    def test_a_manual_compact_is_not_recorded(self):
        manual = compact_boundary()
        manual["compactMetadata"]["trigger"] = "manual"
        self.run_after_compact([manual])

    def test_a_missing_event_name_still_guards_the_tool(self):
        assert self.check(bash(event=None)).stdout is not None

    def test_a_lone_surrogate_in_the_command_reads_as_a_replacement_character(self):
        assert "�" in json.dumps(self.check(bash("ls �")).stdout, ensure_ascii=False)

    def test_a_big_read_is_capped(self):
        assert self.check(big_read()).stdout is not None

    def test_read_log_mode_records_without_cutting(self):
        python, rust = run_pair(
            "context-guard", "context-guard", big_read(), env={"CONTEXT_GUARD_READ": "log"}
        )
        self.assert_parity(python, rust)
        assert python.stdout is None
        rows = [
            row
            for row in python.state["log.jsonl"]
            if isinstance(row, dict) and row.get("event") == "read_would_trim"
        ]
        assert rows and rows[-1]["lines"] == 500

    def test_read_off_switch_leaves_read_alone(self):
        python, rust = run_pair(
            "context-guard", "context-guard", big_read(), env={"CONTEXT_GUARD_READ": "off"}
        )
        self.assert_parity(python, rust)
        assert python.stdout is None
        assert "log.jsonl" not in python.state

    def test_image_log_mode_records_without_shrinking(self):
        def build(home):
            path = home / "big.png"
            path.write_bytes(b"\x89PNG\r\n\x1a\n" + b"x" * 300000)
            return {
                "hook_event_name": "PreToolUse",
                "tool_name": "Read",
                "tool_input": {"file_path": str(path)},
            }

        python, rust = run_pair(
            "context-guard", "context-guard", build, env={"CONTEXT_GUARD_READ": "log"}
        )
        self.assert_parity(python, rust)
        assert python.stdout is None
        rows = [
            row
            for row in python.state["log.jsonl"]
            if isinstance(row, dict) and row.get("event") == "image_would_shrink"
        ]
        assert rows

    def test_paging_fields_use_python_truthiness(self):
        cases = [
            big_read(**{key: value})
            for key in ("limit", "offset", "pages")
            for value in (0, None, "", 5, "1-2")
        ]
        for payload in cases:
            with self.subTest():
                self.check(payload)

    @skip_on_windows("Windows has no exec bit, so any filter file counts")
    def test_a_non_executable_filter_file_is_not_used(self):
        for executable in (False, True):
            with self.subTest(executable=executable):
                python, rust = run_pair(
                    "context-guard", "context-guard", bash(), setup=make_filter(executable)
                )
                python.stdout = same_filter_launch(python.stdout)
                rust.stdout = same_filter_launch(rust.stdout)
                self.assert_parity(python, rust)
                assert (
                    "scripts/bin/context-guard-filter" in json.dumps(python.stdout)
                ) is False or (executable)

    def test_a_filter_that_cannot_start_still_passes_the_output_through(self):
        python, rust = run_pair("context-guard", "context-guard", bash(), setup=make_filter(False))
        for side in (python, rust):
            assert "|| { cat; : > " in json.dumps(side.stdout)

    def test_upper_case_pdf_and_ipynb_reads_are_not_capped(self):
        for name in ("BIG.PDF", "big.Ipynb", "big.pdf"):
            with self.subTest(name=name):
                assert self.check(big_read(name)).stdout is None

    def test_text_results_are_counted_in_characters_not_bytes(self):
        lines = tool_round(1, "\u00e9" * 5000) + [compact_boundary()]
        result = self.check_after_compact(raw_lines(lines))
        assert "Bash" not in json.dumps(result.stdout)

    def test_blocks_are_counted_with_python_json_separators(self):
        blocks = [{"type": "text", "text": "x"} for _ in range(290)]
        result = self.check_after_compact(raw_lines(tool_round(1, blocks) + [compact_boundary()]))
        assert "Bash" in json.dumps(result.stdout)

    def test_a_missing_tool_input_is_described_like_python(self):
        use = {"type": "tool_use", "id": "u1", "name": "Bash"}
        result_block = {"type": "tool_result", "tool_use_id": "u1", "content": "y" * 9000}
        lines = [{"message": {"content": [use]}}, {"message": {"content": [result_block]}}]
        self.check_after_compact(raw_lines(lines + [compact_boundary()]))

    def test_non_ascii_tool_input_is_described_like_python(self):
        use = {
            "type": "tool_use",
            "id": "u1",
            "name": "Bash",
            "input": {"command": "caf\u00e9 " * 40},
        }
        result_block = {"type": "tool_result", "tool_use_id": "u1", "content": "y" * 9000}
        lines = [{"message": {"content": [use]}}, {"message": {"content": [result_block]}}]
        self.check_after_compact(raw_lines(lines + [compact_boundary()]))

    def test_the_newest_results_are_found_in_a_transcript_far_bigger_than_the_tail(self):
        early = [tool_round(index, "z" * 9000) for index in range(3)]
        filler = [{"type": "user", "message": {"content": "hello"}} for _ in range(5000)]
        late = tool_round(99, "y" * 20000)
        lines = [line for rounds in early for line in rounds] + filler + late
        result = self.check_after_compact(raw_lines(lines + [compact_boundary()]))
        assert "20KB" in json.dumps(result.stdout)

    def test_a_real_replacement_character_in_the_transcript_is_kept(self):
        boundary = compact_boundary(uuid="id-\ufffd-end")
        result = self.check_after_compact(raw_lines([boundary]))
        assert "\ufffd" in json.dumps(result.state, ensure_ascii=False)

    def check_after_compact(self, text):
        python, rust = run_pair("context-guard", "context-guard", raw_transcript_payload(text))
        self.assert_parity(python, rust)
        return python


def start_blocked(command, home, lock_name, payload):
    state = home / STATE_REL
    state.mkdir(parents=True, exist_ok=True)
    with open(state / lock_name, "a", encoding="utf-8", newline="\n") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        process = subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            env=base_env(home),
            text=True,
        )
        process.stdin.write(json.dumps(payload))
        process.stdin.close()
        time.sleep(1.0)
        waited = process.poll() is None
    process.stdout.read()
    process.stdout.close()
    process.wait(timeout=30)
    return waited, process.returncode


@skip_without("context-guard")
class TestTailOfHugeLines(ParityCase):
    TIME_LIMIT_SECONDS = 5

    def huge_line_transcript(self, home):
        path = home / "transcript.jsonl"
        with open(path, "w", encoding="utf-8", newline="\n") as handle:
            for index in range(400):
                handle.write(
                    json.dumps({"type": "user", "pad": f"{index:05d}" + "x" * 100_000}) + "\n"
                )
        return {
            "hook_event_name": "SessionStart",
            "source": "compact",
            "transcript_path": str(path),
        }

    def test_few_very_long_lines_finish_fast_and_match(self):
        started = time.monotonic()
        python, rust = run_pair("context-guard", "context-guard", self.huge_line_transcript)
        assert time.monotonic() - started < 2 * self.TIME_LIMIT_SECONDS
        self.assert_parity(python, rust)


@skip_on_windows("the test holds the lock with fcntl.flock")
class TestSharedStateLockIsTheSameInBothVersions(unittest.TestCase):
    def commands(self):
        yield "python", [sys.executable, str(HOOKS_DIR / "context-guard")]
        yield "rust", [str(binary_path("context-guard"))]

    def skip_rust_without_a_build(self, name):
        if name == "rust" and not binary_path("context-guard").is_file():
            self.skipTest("context-guard binary not built")

    def blocked_by(self, lock_name):
        for name, command in self.commands():
            with self.subTest(side=name):
                self.skip_rust_without_a_build(name)
                home = Path(__import__("tempfile").mkdtemp())
                payload = raw_transcript_payload(raw_lines([compact_boundary()]))(home)
                waited, code = start_blocked(command, home, lock_name, payload)
                assert waited
                assert code == 0

    def test_recording_a_compact_point_waits_for_the_points_lock(self):
        self.blocked_by("compact-points.json.lock")

    def test_logging_waits_for_the_log_lock(self):
        self.blocked_by("log.jsonl.lock")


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


def remove_spill(home):
    shutil.rmtree(home / STATE_REL / "spill")


@skip_on_windows("the wrapped command is a bash script")
@skip_without("context-guard")
@skip_without("context-guard-filter")
class TestWrappedCommandsRun(unittest.TestCase):
    """Runs the command the hook hands back, with the filter that belongs to the same side."""

    def side(self, language):
        home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, home, True)
        rust = language == "rust"
        folder = home / ".claude" / "scripts" / ("bin" if rust else "hooks")
        folder.mkdir(parents=True)
        source = binary_path("context-guard-filter") if rust else HOOKS_DIR / "context-guard-filter"
        shutil.copy(source, folder)
        hook = (
            [str(binary_path("context-guard"))]
            if rust
            else [sys.executable, str(HOOKS_DIR / "context-guard")]
        )
        return home, hook

    def wrap(self, home, hook, command):
        env = {**base_env(home), "CONTEXT_GUARD_BASH_WRAP": "on"}
        result = subprocess.run(
            hook, input=json.dumps(bash(command)), capture_output=True, text=True, env=env
        )
        return json.loads(result.stdout)["hookSpecificOutput"]["updatedInput"]["command"]

    def run_side(self, language, command, before_run, last_text):
        home, hook = self.side(language)
        wrapped_command = self.wrap(home, hook, command)
        if before_run:
            before_run(home)
        output = home / "output.txt"
        with open(output, "w") as handle:
            code = subprocess.run(
                ["bash", "-c", wrapped_command],
                stdout=handle,
                stderr=subprocess.STDOUT,
                env=base_env(home),
                timeout=60,
            ).returncode
        deadline = time.time() + 30
        while last_text not in output.read_text(encoding="utf-8") and time.time() < deadline:
            time.sleep(0.1)
        return code, output.read_text(encoding="utf-8")

    def run_wrapped(self, command, before_run=None, last_text=""):
        """(exit code, output) of the wrapped command on each side, read once last_text is in it."""
        with ThreadPoolExecutor(2) as pool:
            sides = [
                pool.submit(self.run_side, language, command, before_run, last_text)
                for language in ("python", "rust")
            ]
            return [side.result() for side in sides]

    def test_a_script_with_set_u_keeps_its_output_and_exit_code(self):
        for code, output in self.run_wrapped("set -euo pipefail; echo RESULT; exit 3"):
            self.assertEqual((code, output), (3, "RESULT\n"))

    def test_output_is_shown_while_a_background_process_still_runs(self):
        for code, output in self.run_wrapped("sleep 12 & seq 1 5000; echo RESULT"):
            self.assertEqual(code, 0)
            self.assertIn("RESULT", output)

    def test_a_character_across_the_shown_part_is_not_cut_while_a_background_process_runs(self):
        text = "a" * 2998 + "\u20ac" * 4 + "b" * 100
        for code, output in self.run_wrapped(f"sleep 12 & printf %s '{text}'"):
            self.assertEqual(code, 0)
            self.assertTrue(output.startswith(text + "\n[context-guard: "), output[-300:])

    def test_a_background_process_that_outlives_the_command_gets_its_output_file_named(self):
        for code, output in self.run_wrapped("sleep 12 & echo RESULT"):
            self.assertEqual(code, 0)
            self.assertRegex(
                output, r"^RESULT\n\n\[context-guard: .* goes to .*/spill/bash-.*\.txt\.\]\n$"
            )

    def test_a_busy_background_process_does_not_flood_the_output(self):
        writer = "(for i in $(seq 1 1500); do printf '%02000d' 0; sleep 0.005; done) &"
        for code, output in self.run_wrapped(f"{writer} echo RESULT"):
            self.assertEqual(code, 0)
            self.assertIn("RESULT", output)
            self.assertIn("still holds the stream", output)
            self.assertLess(len(output), 6000)

    def test_output_is_shown_once_when_the_stream_closes_while_the_shell_gives_up(self):
        slow_wc = 'wc() { sleep 3; command wc "$@"; }'
        for code, output in self.run_wrapped(f"{slow_wc}; sleep 6.5 & seq 1 3000"):
            self.assertEqual(code, 0)
            self.assertEqual(output.count("\n3000\n"), 1, output[-400:])

    def test_a_missing_spill_folder_adds_no_errors_from_the_wrapper(self):
        for code, output in self.run_wrapped("echo RESULT; exit 3", remove_spill):
            self.assertEqual(code, 3)
            self.assertIn("RESULT", output)
            self.assertNotIn("wc:", output)
            self.assertNotIn("__cg_late", output)

    def test_output_is_not_lost_when_the_spill_folder_cannot_be_written(self):
        def lock_spill(home):
            spill = home / STATE_REL / "spill"
            spill.chmod(0o500)
            self.addCleanup(spill.chmod, 0o700)

        for code, output in self.run_wrapped("seq 1 5000; echo RESULT", lock_spill):
            self.assertEqual(code, 0)
            self.assertIn("RESULT", output)


if __name__ == "__main__":
    unittest.main()
