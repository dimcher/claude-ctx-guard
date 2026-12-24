"""Tests for the PostToolUse budgets (bash-budget, output-budget), the opt-in Bash wrapper, the
settings merge, and the transcript-reading fixes in ctxwarn and idle-compact."""

import importlib.machinery
import importlib.util
import json
import os
import shlex
import stat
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
SETTINGS_SCRIPT = HOOKS_DIR / "ctx_guard_settings.py"
ISOLATED_HOME = IsolatedHome()


def setUpModule():
    ISOLATED_HOME.start()


def tearDownModule():
    ISOLATED_HOME.stop()


def load_hook(name):
    path = HOOKS_DIR / name
    spec = importlib.util.spec_from_loader(
        name, importlib.machinery.SourceFileLoader(name, str(path))
    )
    mod = importlib.util.module_from_spec(spec)
    with patch.object(sys, "argv", [name]):
        spec.loader.exec_module(mod)
    return mod


def run_hook(name, payload, env=None):
    result = subprocess.run(
        [sys.executable, str(HOOKS_DIR / name)],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        timeout=20,
        env={**os.environ, **(env or {})},
    )
    return result.stdout


def log_events():
    path = Path(os.environ["HOME"]) / ".claude" / "context-guard" / "log.jsonl"
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def numbered_lines(count, tail=""):
    return "".join(f"{index} abcdef\n" for index in range(count)) + tail


def bash_payload(stdout):
    return {
        "tool_name": "Bash",
        "tool_use_id": "toolu_1",
        "tool_response": {"stdout": stdout, "stderr": "", "interrupted": False, "isImage": False},
    }


def bash_stdout(raw):
    return json.loads(raw)["hookSpecificOutput"]["updatedToolOutput"]["stdout"]


def mcp_payload(response, tool="mcp__fake__fetch", agent_id=None):
    payload = {"tool_name": tool, "tool_response": response}
    if agent_id:
        payload["agent_id"] = agent_id
    return payload


def mcp_text(raw):
    return json.loads(raw)["hookSpecificOutput"]["updatedToolOutput"]


def remove_if_present(path):
    if path.exists():
        path.unlink()


def spill_path_from(text, marker, end):
    return text.split(marker, 1)[1].split(end, 1)[0]


class TestBashBudget(unittest.TestCase):
    def test_small_output_is_left_alone(self):
        assert run_hook("bash-budget", bash_payload(numbered_lines(100))).strip() == ""

    def test_output_at_harness_limit_is_left_to_claude_code(self):
        assert run_hook("bash-budget", bash_payload("x" * 30000)).strip() == ""

    def test_bad_bash_max_output_length_falls_back_to_the_default(self):
        raw = run_hook(
            "bash-budget", bash_payload(numbered_lines(2500)), {"BASH_MAX_OUTPUT_LENGTH": "abc"}
        )
        assert "updatedToolOutput" in raw

    def test_harness_limit_follows_bash_max_output_length(self):
        raw = run_hook(
            "bash-budget", bash_payload(numbered_lines(2500)), {"BASH_MAX_OUTPUT_LENGTH": "10000"}
        )
        assert raw.strip() == ""

    def test_mid_size_output_is_trimmed_at_line_breaks(self):
        stdout = bash_stdout(run_hook("bash-budget", bash_payload(numbered_lines(2500))))
        assert len(stdout) < 6000
        head, rest = stdout.split("\n[bash-budget:", 1)
        assert head.endswith(" abcdef\n")
        assert rest.rsplit("]\n\n", 1)[1].split("\n", 1)[0].endswith(" abcdef")

    def test_error_line_from_hidden_middle_is_shown(self):
        text = numbered_lines(1000) + "Error: boom\n" + numbered_lines(1000)
        assert "- Error: boom" in bash_stdout(run_hook("bash-budget", bash_payload(text)))

    def test_full_output_is_spilled_inside_home(self):
        text = numbered_lines(2500)
        stdout = bash_stdout(run_hook("bash-budget", bash_payload(text)))
        path = spill_path_from(stdout, "Full output: ", ". Grep")
        assert path.startswith(os.environ["HOME"])
        assert text in Path(path).read_text()
        assert stat.S_IMODE(os.stat(path).st_mode) == 384

    def test_other_keys_are_kept(self):
        raw = json.loads(run_hook("bash-budget", bash_payload(numbered_lines(2500))))
        assert set(raw["hookSpecificOutput"]["updatedToolOutput"]) == {
            "stdout",
            "stderr",
            "interrupted",
            "isImage",
        }

    def test_spill_is_logged_in_the_shared_format(self):
        run_hook("bash-budget", bash_payload(numbered_lines(2500)))
        spills = [e for e in log_events() if e.get("event") == "bash_spill"]
        assert spills
        assert spills[-1]["hook"] == "bash-budget"
        assert "ts" in spills[-1]

    def test_global_off_switch_covers_it(self):
        assert (
            run_hook(
                "bash-budget", bash_payload(numbered_lines(1000)), {"CONTEXT_GUARD": "off"}
            ).strip()
            == ""
        )

    def test_off_switch_disables_it(self):
        assert (
            run_hook(
                "bash-budget", bash_payload(numbered_lines(2500)), {"BASH_BUDGET": "off"}
            ).strip()
            == ""
        )

    def test_log_mode_changes_nothing(self):
        assert (
            run_hook(
                "bash-budget", bash_payload(numbered_lines(2500)), {"BASH_BUDGET": "log"}
            ).strip()
            == ""
        )

    def test_log_mode_records_what_a_trim_would_keep(self):
        spill = Path(os.environ["HOME"]) / ".claude" / "context-guard" / "spill"
        before = sorted(p.name for p in spill.glob("*")) if spill.exists() else []
        raw = run_hook("bash-budget", bash_payload(numbered_lines(2500)), {"BASH_BUDGET": "log"})
        assert raw.strip() == ""
        events = [e for e in log_events() if e.get("event") == "bash_would_trim"]
        assert events, "log mode should record what a trim would keep"
        assert 0 < events[-1]["bytes_kept"] < events[-1]["bytes"]
        after = sorted(p.name for p in spill.glob("*")) if spill.exists() else []
        assert after == before, "log mode should not write a spill file"

    def test_log_mode_at_the_harness_limit_records_the_skip(self):
        run_hook(
            "bash-budget",
            bash_payload(numbered_lines(2500)),
            {"BASH_BUDGET": "log", "BASH_MAX_OUTPUT_LENGTH": "100"},
        )
        events = [e for e in log_events() if e.get("event") == "bash_skip_persisted"]
        assert events, "log mode should record the skip at the harness limit"

    def test_bad_input_fails_open(self):
        assert run_hook("bash-budget", {"tool_name": "Bash", "tool_response": "text"}).strip() == ""

    def test_two_medium_streams_over_the_budget_share_one_view(self):
        before = len([e for e in log_events() if e.get("event") == "bash_spill"])
        payload = {
            "tool_name": "Bash",
            "tool_response": {"stdout": "a" * 4500, "stderr": "b" * 4500},
        }
        updated = json.loads(run_hook("bash-budget", payload))["hookSpecificOutput"][
            "updatedToolOutput"
        ]
        assert updated["stdout"].startswith("a" * 1500 + "\n[bash-budget: stdout was 4500")
        assert updated["stdout"].endswith("]\n\n" + "a" * 1000)
        assert updated["stderr"].startswith("b" * 1500 + "\n[bash-budget: stderr was 4500")
        assert len([e for e in log_events() if e.get("event") == "bash_spill"]) == before + 1

    def test_a_small_stream_next_to_a_big_one_is_kept_whole(self):
        payload = {
            "tool_name": "Bash",
            "tool_response": {"stdout": "a" * 9000, "stderr": "b" * 300},
        }
        updated = json.loads(run_hook("bash-budget", payload))["hookSpecificOutput"][
            "updatedToolOutput"
        ]
        assert updated["stderr"] == "b" * 300
        assert updated["stdout"].startswith("a" * 2820 + "\n[bash-budget: stdout was 9000")

    def test_two_streams_that_fit_the_budget_together_are_left_alone(self):
        payload = {
            "tool_name": "Bash",
            "tool_response": {"stdout": "a" * 4000, "stderr": "b" * 3900},
        }
        assert run_hook("bash-budget", payload).strip() == ""


class TestOutputBudget(unittest.TestCase):
    def test_bad_numeric_env_values_fall_back_to_the_defaults(self):
        env = {"OUTPUT_BUDGET_BYTES": "abc", "OUTPUT_BUDGET_HEAD": "x", "OUTPUT_BUDGET_TAIL": "?"}
        raw = run_hook("output-budget", mcp_payload(numbered_lines(5000)), env)
        assert len(mcp_text(raw).encode("utf-8")) < 9000

    def test_small_result_is_left_alone(self):
        assert run_hook("output-budget", mcp_payload("x" * 1000)).strip() == ""

    def test_big_text_result_is_cut_and_spilled(self):
        text = numbered_lines(5000)
        short = mcp_text(run_hook("output-budget", mcp_payload([{"type": "text", "text": text}])))
        assert len(short.encode("utf-8")) < 9000
        assert short.startswith("0 abcdef\n")
        assert short.endswith("4999 abcdef\n")
        path = spill_path_from(short, "Full result: ", ". Read only")
        assert Path(path).read_text() == text

    def test_paging_cursor_at_the_end_survives(self):
        text = json.dumps(
            {
                "items": [{"n": index, "pad": "x" * 40} for index in range(800)],
                "next_cursor": "abc123",
            }
        )
        short = mcp_text(run_hook("output-budget", mcp_payload(text)))
        assert '"next_cursor": "abc123"' in short
        assert "not valid JSON on their own" in short

    def test_tail_can_be_turned_off(self):
        short = mcp_text(
            run_hook(
                "output-budget", mcp_payload(numbered_lines(5000)), {"OUTPUT_BUDGET_TAIL": "0"}
            )
        )
        assert short.rstrip().endswith("hand it to a subagent.]")

    def test_global_off_switch_covers_it(self):
        assert (
            run_hook("output-budget", mcp_payload("x" * 50000), {"CONTEXT_GUARD": "off"}).strip()
            == ""
        )

    def test_head_and_tail_never_split_a_multibyte_character(self):
        short = mcp_text(run_hook("output-budget", mcp_payload("é" * 30000)))
        head, rest = short.split("\n\n[output-budget:", 1)
        assert head.strip("é") == ""
        assert rest.split("]\n\n", 1)[1].strip("é") == ""

    def test_subagent_gets_the_full_result(self):
        raw = run_hook("output-budget", mcp_payload("x" * 50000, agent_id="agent-1"))
        assert raw.strip() == ""
        assert log_events()[-1]["reason"] == "subagent"

    def test_exempt_prefix_is_never_cut(self):
        raw = run_hook(
            "output-budget",
            mcp_payload("x" * 50000, tool="mcp__codegraph__explore"),
            {"OUTPUT_BUDGET_EXEMPT": "mcp__codegraph__, mcp__other__"},
        )
        assert raw.strip() == ""

    def test_result_with_an_image_block_is_left_alone(self):
        blocks = [
            {"type": "text", "text": "x" * 50000},
            {"type": "image", "data": "AAAA", "mimeType": "image/png"},
        ]
        assert run_hook("output-budget", mcp_payload(blocks)).strip() == ""

    def test_non_mcp_tool_is_ignored(self):
        assert run_hook("output-budget", mcp_payload("x" * 50000, tool="WebFetch")).strip() == ""

    def test_budget_and_head_come_from_env(self):
        short = mcp_text(
            run_hook(
                "output-budget",
                mcp_payload("y" * 3000),
                {
                    "OUTPUT_BUDGET_BYTES": "2000",
                    "OUTPUT_BUDGET_HEAD": "500",
                    "OUTPUT_BUDGET_TAIL": "300",
                },
            )
        )
        head, rest = short.split("\n\n[output-budget", 1)
        assert head == "y" * 500
        assert rest.split("]\n\n", 1)[1] == "y" * 300

    def test_head_and_tail_over_the_budget_are_scaled_to_fit(self):
        short = mcp_text(
            run_hook(
                "output-budget",
                mcp_payload("y" * 9000),
                {
                    "OUTPUT_BUDGET_BYTES": "2000",
                    "OUTPUT_BUDGET_HEAD": "3000",
                    "OUTPUT_BUDGET_TAIL": "1000",
                },
            )
        )
        head, rest = short.split("\n\n[output-budget", 1)
        assert head == "y" * 1500
        assert rest.split("]\n\n", 1)[1] == "y" * 500

    def test_log_mode_records_but_does_not_cut(self):
        raw = run_hook("output-budget", mcp_payload("z" * 50000), {"OUTPUT_BUDGET": "log"})
        assert raw.strip() == ""
        events = [e for e in log_events() if e.get("event") == "mcp_would_trim"]
        assert events[-1]["bytes"] == 50000
        assert events[-1]["bytes_shown"] == 8000  # the default head 6000 plus tail 2000

    def test_off_switch_disables_it(self):
        assert (
            run_hook("output-budget", mcp_payload("x" * 50000), {"OUTPUT_BUDGET": "off"}).strip()
            == ""
        )

    def test_bad_input_fails_open(self):
        result = subprocess.run(
            [sys.executable, str(HOOKS_DIR / "output-budget")],
            input="not json",
            capture_output=True,
            text=True,
            timeout=20,
        )
        assert (result.returncode, result.stdout.strip()) == (0, "")


def transcript_with_version(directory, version, extra=""):
    path = os.path.join(directory, f"transcript-{version}.jsonl")
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(
            json.dumps({"type": "user", "version": version, "message": {"content": "hi"}})
            + "\n"
            + extra
        )
    return path


def tool_result_line(text, version):
    block = {"type": "tool_result", "tool_use_id": "toolu_1", "content": text}
    return (
        json.dumps(
            {"type": "user", "version": version, "message": {"content": [block]}},
            ensure_ascii=False,
        )
        + "\n"
    )


def trim_state_path():
    return Path(os.environ["HOME"]) / ".claude" / "context-guard" / "trim-check.json"


class TestContextGuardBashWrapMode(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("context-guard")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        remove_if_present(trim_state_path())

    def payload(self, transcript=None):
        return {
            "tool_name": "Bash",
            "tool_input": {"command": "ls -la"},
            "transcript_path": transcript,
        }

    def wrapped(self, payload, env=None):
        with patch.dict(os.environ, env or {}):
            return self.mod.guard_bash(payload) is not None

    def test_auto_leaves_bash_alone_on_a_verified_version(self):
        assert not self.wrapped(self.payload(transcript_with_version(self.tmpdir, "2.1.339")))

    def test_auto_wraps_on_an_older_version(self):
        assert self.wrapped(self.payload(transcript_with_version(self.tmpdir, "2.1.300")))

    def test_auto_wraps_when_the_version_is_unknown(self):
        assert self.wrapped(self.payload())

    def test_on_always_wraps_and_off_never_does(self):
        verified = self.payload(transcript_with_version(self.tmpdir, "2.1.339"))
        assert self.wrapped(verified, {"CONTEXT_GUARD_BASH_WRAP": "on"})
        assert not self.wrapped(self.payload(), {"CONTEXT_GUARD_BASH_WRAP": "off"})


class TestContextGuardBashWrapKeepsShellState(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("context-guard")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.target = os.path.realpath(tempfile.mkdtemp())

    def wrapped_command(self, command):
        spill = Path(self.tmpdir) / "spill.txt"
        with (
            patch.object(self.mod, "FILTER_BIN", "/nonexistent"),
            patch.object(self.mod, "FILTER", str(HOOKS_DIR / "context-guard-filter")),
        ):
            return self.mod.bash_wrapper(command, str(spill))

    def run_like_the_harness(self, command):
        cwd_file = Path(self.tmpdir) / "cwd"
        script = f'eval "$CMD" < /dev/null && pwd -P >| {shlex.quote(str(cwd_file))}'
        env = {**os.environ, "CMD": self.wrapped_command(command)}
        result = subprocess.run(
            ["bash", "-c", script],
            cwd=self.tmpdir,
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        cwd = cwd_file.read_text().strip() if cwd_file.exists() else None
        return result, cwd

    def test_cd_carries_over_to_the_shell_after_the_command(self):
        result, cwd = self.run_like_the_harness(f"cd {shlex.quote(self.target)} && echo moved")
        assert result.stdout == "moved\n"
        assert cwd == self.target

    def test_exit_status_survives(self):
        result, cwd = self.run_like_the_harness("echo before; exit 7")
        assert result.returncode == 7
        assert result.stdout == "before\n"
        assert cwd is None

    def test_failing_last_command_status_survives(self):
        result, _ = self.run_like_the_harness(f"cd {shlex.quote(self.target)}; false")
        assert result.returncode == 1

    def test_exported_variable_is_visible_to_later_commands_in_the_same_call(self):
        result, _ = self.run_like_the_harness("export CG_X=5; echo $CG_X")
        assert result.stdout == "5\n"

    def test_subagent_bash_is_never_wrapped(self):
        payload = {"tool_name": "Bash", "tool_input": {"command": "ls"}, "agent_id": "agent-1"}
        with patch.dict(os.environ, {"CONTEXT_GUARD_BASH_WRAP": "on"}):
            assert self.mod.guard_bash(payload) is None

    def test_main_thread_bash_is_still_wrapped(self):
        payload = {"tool_name": "Bash", "tool_input": {"command": "ls"}}
        with patch.dict(os.environ, {"CONTEXT_GUARD_BASH_WRAP": "on"}):
            assert self.mod.guard_bash(payload) is not None


class TestTrimSelfCheck(unittest.TestCase):
    """bash-budget records each trim; the next call reads the transcript and judges the version."""

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        remove_if_present(trim_state_path())
        self.guard = load_hook("context-guard")

    def trim(self, version):
        transcript = transcript_with_version(self.tmpdir, version)
        stdout = "".join(f"{index} line {index * 7919 % 100003}\n" for index in range(900))
        payload = {**bash_payload(stdout), "transcript_path": transcript}
        return transcript, stdout, bash_stdout(run_hook("bash-budget", payload))

    def append(self, transcript, text):
        with open(transcript, "a", encoding="utf-8") as handle:
            handle.write(text)

    def test_trim_seen_in_transcript_keeps_wrapper_off_even_on_older_version(self):
        transcript, _, shown = self.trim("2.1.300")
        self.append(transcript, tool_result_line(shown, "2.1.300"))
        assert not self.guard.guard_bash(
            {"tool_name": "Bash", "tool_input": {"command": "ls"}, "transcript_path": transcript}
        )
        assert "trim_honored" in [event.get("event") for event in log_events()]

    def test_full_output_in_transcript_turns_wrapper_back_on(self):
        transcript, full, _ = self.trim("2.1.339")
        self.append(transcript, tool_result_line(full, "2.1.339"))
        result = self.guard.guard_bash(
            {"tool_name": "Bash", "tool_input": {"command": "ls"}, "transcript_path": transcript}
        )
        assert result is not None
        assert "trim_not_honored" in [event.get("event") for event in log_events()]

    def test_unseen_trim_stays_pending(self):
        transcript, _, _ = self.trim("2.1.339")
        self.guard.guard_bash(
            {"tool_name": "Bash", "tool_input": {"command": "ls"}, "transcript_path": transcript}
        )
        assert len(json.loads(trim_state_path().read_text())["pending"]) == 1


def compiled_prefix(name, home=None):
    binary = shlex.quote(os.path.join(home or os.path.expanduser("~"), ".claude/scripts/bin", name))
    return (
        f'[ "${{CTX_GUARD_COMPILED:-}}" != off ] && [ -x {binary} ] && '
        f"{{ {binary}; s=$?; [ $s -eq 126 ] || [ $s -eq 127 ] || exit $s; }}; "
    )


class TestSettingsMerge(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()
        self.path = Path(self.dir) / "settings.json"

    def merge(self):
        return subprocess.run(
            [sys.executable, str(SETTINGS_SCRIPT), str(self.path), "/h", "/opt/py"],
            capture_output=True,
            text=True,
        )

    def post_tool_scripts(self):
        entries = json.loads(self.path.read_text())["hooks"]["PostToolUse"]
        return sorted((e["matcher"], e["hooks"][0]["command"]) for e in entries)

    def test_both_post_tool_hooks_survive_one_merge(self):
        self.merge()
        assert self.post_tool_scripts() == [
            (
                "Bash",
                f"[ -f /h/bash-budget ] || exit 0; {compiled_prefix('bash-budget')}exec /opt/py -S /h/bash-budget",
            ),
            (
                "mcp__.*",
                f"[ -f /h/output-budget ] || exit 0; {compiled_prefix('output-budget')}exec /opt/py -S /h/output-budget",
            ),
        ]

    def test_second_merge_changes_nothing(self):
        self.merge()
        first = self.path.read_text()
        self.merge()
        assert self.path.read_text() == first

    def test_foreign_post_tool_hook_is_kept(self):
        self.path.write_text(
            json.dumps(
                {"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "/x/mine"}]}]}}
            )
        )
        self.merge()
        commands = [
            h["command"]
            for e in json.loads(self.path.read_text())["hooks"]["PostToolUse"]
            for h in e["hooks"]
        ]
        assert "/x/mine" in commands
        assert len(commands) == 3

    def test_unparseable_settings_are_not_touched(self):
        broken = '{"env": {"A": "1"},, }'
        self.path.write_text(broken)
        result = self.merge()
        assert result.returncode == 2
        assert self.path.read_text() == broken

    def test_remove_takes_out_both_post_tool_hooks(self):
        self.merge()
        subprocess.run(
            [sys.executable, str(SETTINGS_SCRIPT), "--remove", str(self.path)], check=True
        )
        assert "PostToolUse" not in json.loads(self.path.read_text()).get("hooks", {})

    def test_remove_does_not_create_a_missing_file(self):
        subprocess.run(
            [sys.executable, str(SETTINGS_SCRIPT), "--remove", str(self.path)], check=True
        )
        assert not self.path.exists()

    def test_paths_with_spaces_are_quoted_and_still_recognised(self):
        subprocess.run(
            [
                sys.executable,
                str(SETTINGS_SCRIPT),
                str(self.path),
                "/My Home/hooks",
                "/opt/my py/python3",
            ],
            check=True,
        )
        entry = json.loads(self.path.read_text())["hooks"]["Notification"][0]
        compiled = compiled_prefix("idle-compact")
        assert (
            entry["hooks"][0]["command"]
            == f"[ -f '/My Home/hooks/idle-compact' ] || exit 0; {compiled}exec '/opt/my py/python3' '/My Home/hooks/idle-compact'"
        )
        subprocess.run(
            [sys.executable, str(SETTINGS_SCRIPT), "--remove", str(self.path)], check=True
        )
        assert "hooks" not in json.loads(self.path.read_text())

    def test_file_mode_is_kept(self):
        self.path.write_text("{}")
        os.chmod(self.path, 0o600)
        self.merge()
        assert stat.S_IMODE(os.stat(self.path).st_mode) == 384


def usage_line(tokens, long_cache=0, short_cache=0):
    usage = {"input_tokens": tokens, "cache_read_input_tokens": 0}
    if long_cache or short_cache:
        usage["cache_creation"] = {
            "ephemeral_1h_input_tokens": long_cache,
            "ephemeral_5m_input_tokens": short_cache,
        }
    return json.dumps({"type": "assistant", "message": {"model": "m", "usage": usage}}) + "\n"


class TestCtxwarnTranscriptReading(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("ctxwarn")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.transcript = os.path.join(self.tmpdir, "transcript.jsonl")
        self.mod.STATE_DIR = os.path.join(self.tmpdir, "state")
        os.makedirs(self.mod.STATE_DIR, exist_ok=True)

    def append(self, text):
        with open(self.transcript, "a") as handle:
            handle.write(text)

    def test_line_still_being_written_is_read_next_time(self):
        line = usage_line(90000)
        self.append(usage_line(1000) + line[:20])
        assert self.mod.scan_transcript_incremental(self.transcript, 5000)[0] == 1000
        self.append(line[20:])
        assert self.mod.scan_transcript_incremental(self.transcript, 5000)[0] == 90000

    def test_lines_left_when_time_runs_out_are_not_skipped(self):
        self.append(usage_line(1000) + usage_line(2000) + usage_line(3000))
        with patch.object(self.mod, "HOOK_TIME_BUDGET_MS", 0):
            assert self.mod.scan_transcript_incremental(self.transcript, 5000)[0] == 0
        assert self.mod.scan_transcript_incremental(self.transcript, 5000)[0] == 3000

    def test_size_is_kept_when_no_new_usage_arrives(self):
        self.append(usage_line(120000))
        self.mod.scan_transcript_incremental(self.transcript, 5000)
        self.append(json.dumps({"type": "user", "message": {"content": "hi"}}) + "\n")
        assert self.mod.scan_transcript_incremental(self.transcript, 5000)[0] == 120000

    def test_line_separator_inside_a_string_does_not_split_the_line(self):
        entry = json.loads(usage_line(70000))
        entry["message"]["content"] = "a b"
        self.append(json.dumps(entry, ensure_ascii=False) + "\n")
        assert self.mod.scan_transcript_incremental(self.transcript, 5000)[0] == 70000


class TestCompactPoints(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        sys.path.insert(0, str(HOOKS_DIR))
        import ctx_guard_compact_points

        self.points = ctx_guard_compact_points
        remove_if_present(Path(self.points.POINTS_PATH))

    def boundary(self, trigger, tokens, uuid):
        meta = {"trigger": trigger, "preTokens": tokens}
        return (
            json.dumps(
                {
                    "type": "system",
                    "subtype": "compact_boundary",
                    "uuid": uuid,
                    "compactMetadata": meta,
                }
            )
            + "\n"
        )

    def transcript(self, text):
        path = os.path.join(self.tmpdir, "t.jsonl")
        Path(path).write_text(text)
        return path

    def test_only_automatic_compacts_are_recorded_once(self):
        path = self.transcript(
            self.boundary("auto", 210000, "a") + self.boundary("manual", 90000, "b")
        )
        assert self.points.record(path) == 210000
        assert self.points.record(path) is None

    def test_too_few_samples_learn_nothing(self):
        for index, tokens in enumerate((210000, 220000)):
            self.points.record(self.transcript(self.boundary("auto", tokens, str(index))))
        assert self.points.learned_trigger() is None

    def test_context_guard_records_at_session_start_after_a_compact(self):
        path = self.transcript(self.boundary("auto", 215000, "c"))
        load_hook("context-guard").decide(
            {"hook_event_name": "SessionStart", "source": "compact", "transcript_path": path}
        )
        assert "compact_point" in [event.get("event") for event in log_events()]


class TestIdleCompactTriggerAndCache(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(os.environ, {"IDLE_COMPACT": "off"}):
            cls.mod = load_hook("idle-compact")

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp()
        self.transcript = os.path.join(self.tmpdir, "transcript.jsonl")

    def write(self, text):
        with open(self.transcript, "w", encoding="utf-8") as handle:
            handle.write(text)

    def test_ceiling_unchanged_without_a_window(self):
        assert self.mod.effective_ceiling(60000, 120000) == 120000

    def test_ceiling_stays_below_claude_codes_own_compact_point(self):
        # Fix #4: effective_ceiling now has a floor at the configured ceiling,
        # so a low window trigger cannot collapse the safety net. When the
        # configured ceiling (340000) exceeds the window-capped value (198000),
        # the configured ceiling wins.
        with patch.dict(os.environ, {"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "250000"}):
            assert self.mod.effective_ceiling(190000, 340000) == 340000

    def test_clamped_ceiling_never_drops_below_the_threshold(self):
        # Fix #4: effective_ceiling floors at raised = max(ceiling, threshold + margin).
        # With threshold=110000, ceiling=120000, margin=20000: raised=130000.
        # A low window trigger (150000 - 32000 - 20000 = 98000) cannot drag
        # the ceiling below raised. Previously this returned 110000.
        with patch.dict(os.environ, {"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "150000"}):
            assert self.mod.effective_ceiling(110000, 120000) == 130000

    def test_tail_lines_split_on_newline_only(self):
        entry = json.loads(usage_line(80000))
        entry["message"]["content"] = "a b\u0085c"
        self.write(json.dumps(entry, ensure_ascii=False) + "\n")
        assert self.mod.context_tokens(self.transcript) == 80000

    def test_ceiling_follows_learned_compact_points(self):
        import ctx_guard_compact_points

        points = Path(ctx_guard_compact_points.POINTS_PATH)
        points.parent.mkdir(parents=True, exist_ok=True)
        samples = [
            {"id": str(tokens), "tokens": tokens, "ts": 0}
            for tokens in (205000, 210000, 230000, 240000)
        ]
        points.write_text(json.dumps({"250000": samples}))
        try:
            with patch.dict(os.environ, {"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "250000"}):
                assert self.mod.autocompact_trigger_with_source() == (205000, "learned")
                assert self.mod.effective_ceiling(150000, 340000) == 340000
            with patch.dict(os.environ, {"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "300000"}):
                assert self.mod.autocompact_trigger_with_source() == (268000, "window")
        finally:
            points.unlink()

    def test_cache_wait_is_only_logged_by_default(self):
        self.write(usage_line(150000, long_cache=4000))
        assert self.mod.session_wait_seconds(self.transcript) == (300, False)
        self.mod.log_cache_wait_candidate(self.transcript, 300)
        assert log_events()[-1]["would_wait"] == 3000

    def test_long_cache_session_waits_until_just_before_expiry(self):
        self.write(usage_line(150000, long_cache=4000) + usage_line(151000))
        with patch.dict(os.environ, {"IDLE_COMPACT_CACHE_WAIT": "on"}):
            assert self.mod.session_wait_seconds(self.transcript) == (3000, True)

    def test_short_cache_session_keeps_the_default_wait(self):
        self.write(usage_line(150000, short_cache=4000))
        assert self.mod.session_wait_seconds(self.transcript) == (300, False)

    def test_explicit_wait_wins_over_the_cache_rule(self):
        self.write(usage_line(150000, long_cache=4000))
        with patch.dict(os.environ, {"IDLE_COMPACT_WAIT": "900", "IDLE_COMPACT_CACHE_WAIT": "on"}):
            assert self.mod.session_wait_seconds(self.transcript) == (900, False)

    def test_cache_timed_wait_is_not_backed_off(self):
        self.write(usage_line(150000, long_cache=4000))
        with (
            patch.object(self.mod, "recent_compact_count", lambda _state, _session: 5),
            patch.dict(os.environ, {"IDLE_COMPACT_CACHE_WAIT": "on"}),
        ):
            assert self.mod.scaled_wait_seconds({}, self.transcript) == 3000
            assert self.mod.scaled_wait_seconds({}, None) == 900

    def test_old_pending_claim_outlives_the_longest_wait(self):
        entry = {"status": "pending", "mtime": 1, "ts": time.time() - 4000}
        with patch.dict(os.environ, {"IDLE_COMPACT_CACHE_WAIT": "on"}):
            assert self.mod.already_handled(entry, 1)
        assert not self.mod.already_handled(entry, 1)

    def test_claim_lifetime_follows_the_session(self):
        self.write(usage_line(150000, short_cache=4000))
        assert self.mod.claim_wait_seconds(self.transcript) == 900
        self.write(usage_line(150000, long_cache=4000))
        with patch.dict(os.environ, {"IDLE_COMPACT_CACHE_WAIT": "on"}):
            assert self.mod.claim_wait_seconds(self.transcript) == 3000

    def test_short_cache_claim_expires_after_its_own_wait(self):
        entry = {"status": "pending", "mtime": 1, "ts": time.time() - 1100, "wait": 900}
        assert not self.mod.already_handled(entry, 1)


if __name__ == "__main__":
    unittest.main()
